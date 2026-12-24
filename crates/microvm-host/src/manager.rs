use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::auth::ReplayCache;
use crate::config::{BackendMode, HostConfig};
use crate::error::{HostError, HostResult};
use crate::firecracker::{
    FirecrackerBackend, HypervisorBackend, MockBackend, StartVmSpec, StartedVm,
};
use crate::model::{
    ActionResponse, ClearBootstrapResponse, CreateSandboxRequest, CreateSandboxResponse,
    DeleteResponse, HealthResponse, HostStatusResponse, ListSandboxesResponse, ListedSandboxDto,
    MachineSize, ResumeSandboxRequest, SandboxInfoResponse, SandboxRecord, SandboxState,
    UsageResponse, sandbox_id_for_key, validate_sandbox_id,
};
use crate::network::NetworkManager;
use crate::storage::StorageManager;
use crate::store::{HostCapacityLimits, ReservationOutcome, ReserveSandboxInput, Store};

pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// Keep the map lock synchronous and short. A per-ID handle is retained by
// every waiter, so the last caller can remove the entry even on early returns.
#[derive(Default)]
struct SandboxLocks(std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>);

struct SandboxLock<'a> {
    registry: &'a SandboxLocks,
    id: &'a str,
    mutex: Arc<Mutex<()>>,
}

impl SandboxLocks {
    fn acquire<'a>(&'a self, id: &'a str) -> SandboxLock<'a> {
        let mutex = self
            .0
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default()
            .clone();
        SandboxLock {
            registry: self,
            id,
            mutex,
        }
    }
}

impl Drop for SandboxLock<'_> {
    fn drop(&mut self) {
        let mut map = self.registry.0.lock().unwrap();
        if Arc::strong_count(&self.mutex) == 2 {
            map.remove(self.id);
        }
    }
}

pub struct SandboxManager {
    config: HostConfig,
    store: Arc<Store>,
    storage: StorageManager,
    network: NetworkManager,
    backend: Arc<dyn HypervisorBackend>,
    /// Host-level allocation mutex serializing slot reservation + capacity checks +
    /// `Provisioning` DB transitions BEFORE creating TAP/LV/VM resources.
    /// Lock ordering: `sandbox_lock(id)` -> `alloc_lock` -> `store.conn`.
    alloc_lock: Mutex<()>,
    locks: Arc<SandboxLocks>,
    replay_cache: ReplayCache,
    now: ClockFn,
}

impl SandboxManager {
    pub fn new(config: HostConfig) -> HostResult<Self> {
        let backend: Arc<dyn HypervisorBackend> = match config.backend_mode {
            BackendMode::Firecracker => Arc::new(FirecrackerBackend::from_config(&config)),
            BackendMode::Mock => Arc::new(MockBackend::new()),
        };
        Self::with_backend(config, backend, Arc::new(system_now_ms))
    }

    pub fn with_backend(
        config: HostConfig,
        backend: Arc<dyn HypervisorBackend>,
        now: ClockFn,
    ) -> HostResult<Self> {
        let storage = StorageManager::from_config(&config);
        let network = NetworkManager::new(config.uplink_iface.clone(), config.enable_network_setup);
        Self::with_dependencies(config, storage, network, backend, now)
    }

    pub fn with_dependencies(
        config: HostConfig,
        storage: StorageManager,
        network: NetworkManager,
        backend: Arc<dyn HypervisorBackend>,
        now: ClockFn,
    ) -> HostResult<Self> {
        let store = Arc::new(Store::open(&config.db_path())?);
        let locks = Arc::new(SandboxLocks::default());
        // Persist the child identity before any UDS configuration or boot.
        let provisioning_store = store.clone();
        backend.set_spawn_handler(Arc::new(move |id, pid, identity| {
            provisioning_store.record_provisioning_pid(id, pid, identity)
        }));

        // Wire child reaper exit notifications so unexpected Firecracker crashes
        // update SQLite state and close open billing intervals immediately.
        let store_for_exit = Arc::clone(&store);
        let locks_for_exit = Arc::clone(&locks);
        let now_for_exit = Arc::clone(&now);
        backend.set_exit_handler(Arc::new(move |sandbox_id, vm, exit| {
            let pid = vm.pid;
            let store = Arc::clone(&store_for_exit);
            let locks = Arc::clone(&locks_for_exit);
            let now_fn = Arc::clone(&now_for_exit);
            tokio::spawn(async move {
                let lock = locks.acquire(&sandbox_id);
                let _guard = lock.mutex.lock().await;
                let ts = now_fn();
                let err_msg = if exit.is_clean() {
                    None
                } else {
                    Some(format!(
                        "Firecracker process (pid {pid}) exited unexpectedly ({})",
                        exit.describe()
                    ))
                };
                match store.mark_exited_if_pid_matches(
                    &sandbox_id,
                    pid,
                    vm.pid_identity.as_deref(),
                    err_msg.as_deref(),
                    ts,
                ) {
                    Ok(true) => {
                        warn!(
                            sandbox_id = %sandbox_id,
                            pid,
                            exit = %exit.describe(),
                            "reaper updated SQLite state after unexpected Firecracker exit"
                        );
                    }
                    Ok(false) => {}
                    Err(e) => {
                        warn!(
                            sandbox_id = %sandbox_id,
                            pid,
                            error = %e,
                            "reaper failed updating SQLite after unexpected Firecracker exit"
                        );
                    }
                }
            });
        }));

        Ok(Self {
            config,
            store,
            storage,
            network,
            backend,
            alloc_lock: Mutex::new(()),
            locks,
            replay_cache: ReplayCache::new(),
            now,
        })
    }

    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn replay_cache(&self) -> &ReplayCache {
        &self.replay_cache
    }

    pub async fn lock_table_len(&self) -> usize {
        self.locks.0.lock().unwrap().len()
    }

    pub fn now_ms(&self) -> i64 {
        (self.now)()
    }

    fn capacity_limits(&self) -> HostCapacityLimits {
        HostCapacityLimits {
            max_running_vms: self.config.max_running_vms,
            max_vcpus: self.config.max_vcpus,
            max_memory_mib: self.config.max_memory_mib,
        }
    }

    pub async fn init_host(&self) -> HostResult<()> {
        tokio::fs::create_dir_all(self.config.snapshots_dir())
            .await
            .map_err(|e| HostError::internal("init_dirs", e.to_string(), false))?;
        tokio::fs::create_dir_all(self.config.run_dir())
            .await
            .map_err(|e| HostError::internal("init_dirs", e.to_string(), false))?;
        self.network.ensure_host_rules().await?;
        self.reconcile_on_boot().await?;
        Ok(())
    }

    /// Reconcile persisted sandboxes after daemon restart:
    /// - `Ready` VMs whose verified Firecracker process is gone (or whose PID was recycled
    ///   by an unrelated host daemon) transition cleanly to `Stopped` and close open billing intervals.
    /// - `Provisioning` rows interrupted by a crash before ever reaching `Ready` are cleaned up
    ///   (stray process stopped, TAP & partial disk removed, DB row deleted) so slots and capacity
    ///   never leak; interrupted `resume`/`reset` rows (with prior run intervals) preserve their
    ///   disk and transition to `Error`.
    /// - `Stopping` rows whose process is gone transition cleanly to `Stopped`.
    pub async fn reconcile_on_boot(&self) -> HostResult<()> {
        let now = self.now_ms();
        for rec in self.store.list()? {
            match rec.state {
                SandboxState::Ready => {
                    if !self.backend.is_alive(&rec).await {
                        warn!(
                            sandbox_id = %rec.id,
                            pid = ?rec.pid,
                            "reconcile: running microVM process gone or PID mismatched; marking stopped"
                        );
                        let snap_exists = rec.has_snapshot
                            && PathBuf::from(&rec.snapshot_dir).join("vmstate").exists()
                            && PathBuf::from(&rec.snapshot_dir).join("mem").exists();
                        self.store.update_stopped(&rec.id, snap_exists, now)?;
                    }
                }
                SandboxState::Provisioning => {
                    warn!(
                        sandbox_id = %rec.id,
                        slot = rec.slot,
                        "reconcile: recovering sandbox interrupted in provisioning state"
                    );
                    self.backend.stop_cold(&rec).await?;
                    if self.store.has_run_intervals(&rec.id)? {
                        // Previously booted sandbox interrupted mid-resume/reset: preserve user disk.
                        self.store.update_error(
                            &rec.id,
                            "Host restarted during sandbox provisioning",
                            now,
                        )?;
                    } else {
                        // Interrupted initial create: clean up partial resources & release slot.
                        remove_snapshot_files(&rec.snapshot_dir).await;
                        self.network.remove_tap(&rec.network()).await;
                        self.storage.delete_disk(&rec.id, &rec.rootfs_path).await?;
                        self.store.delete(&rec.id)?;
                    }
                }
                SandboxState::Stopping => {
                    if !self.backend.is_alive(&rec).await {
                        let snap_exists = rec.has_snapshot
                            && PathBuf::from(&rec.snapshot_dir).join("vmstate").exists()
                            && PathBuf::from(&rec.snapshot_dir).join("mem").exists();
                        self.store.update_stopped(&rec.id, snap_exists, now)?;
                    }
                }
                SandboxState::Stopped | SandboxState::Error | SandboxState::Deleted => {}
            }
        }
        Ok(())
    }

    pub async fn create(
        &self,
        req: CreateSandboxRequest,
    ) -> HostResult<(CreateSandboxResponse, bool)> {
        let key = req.idempotency_key.trim();
        if key.is_empty() || key.len() > 256 {
            return Err(HostError::bad_request(
                "invalid_idempotency_key",
                "idempotencyKey must be 1..256 characters",
            ));
        }
        let machine = MachineSize::parse(&req.machine)?;
        validate_env_b64(&req.env_file_b64)?;

        let sandbox_id = sandbox_id_for_key(key);
        let lock = self.locks.acquire(&sandbox_id);
        let _guard = lock.mutex.lock().await;

        let now = self.now_ms();
        let rootfs_path = self.storage.rootfs_path_for(&sandbox_id);
        let snapshot_dir = self
            .config
            .snapshots_dir()
            .join(&sandbox_id)
            .to_string_lossy()
            .into_owned();

        // Serialize capacity check + slot allocation + DB `Provisioning` row insert under
        // `alloc_lock` + SQLite IMMEDIATE transaction BEFORE creating disk, TAP, or VM.
        let reservation = {
            let _alloc_guard = self.alloc_lock.lock().await;
            self.store.reserve_provisioning(
                ReserveSandboxInput {
                    id: sandbox_id.clone(),
                    idempotency_key: key.to_string(),
                    machine,
                    rootfs_path,
                    snapshot_dir,
                    env_file_b64: req.env_file_b64,
                    now_ms: now,
                },
                self.capacity_limits(),
            )
        };

        let record = match reservation? {
            ReservationOutcome::Existing(existing) => {
                return Ok((
                    CreateSandboxResponse {
                        sandbox_id: existing.id,
                        state: existing.state,
                        machine: existing.machine,
                        created_at: existing.created_at_ms,
                    },
                    false,
                ));
            }
            ReservationOutcome::Reserved(rec) => rec,
        };

        let net = record.network();

        let provisioned_rootfs = match self
            .storage
            .provision_disk(&sandbox_id, machine, self.backend.is_mock())
            .await
        {
            Ok(path) => path,
            Err(e) => {
                // A failed rollback must remain discoverable by boot reconciliation.
                if !matches!(
                    e,
                    HostError::Internal {
                        code: "disk_rollback_failed",
                        ..
                    }
                ) {
                    self.store.delete(&sandbox_id)?;
                }
                return Err(e);
            }
        };

        if let Err(e) = self.network.ensure_tap(&net).await {
            self.storage
                .delete_disk(&sandbox_id, &provisioned_rootfs)
                .await?;
            self.store.delete(&sandbox_id)?;
            return Err(e);
        }

        if let Err(e) = self.boot_reserved(&record, machine).await {
            self.stop_partial_start(&record.id).await?;
            self.network.remove_tap(&net).await;
            self.storage
                .delete_disk(&sandbox_id, &provisioned_rootfs)
                .await?;
            self.store.delete(&sandbox_id)?;
            return Err(e);
        }
        info!(sandbox_id = %sandbox_id, machine = machine.as_str(),slot = record.slot, "created Firecracker microVM");
        Ok((
            CreateSandboxResponse {
                sandbox_id: record.id,
                state: SandboxState::Ready,
                machine,
                created_at: now,
            },
            true,
        ))
    }

    // Do not release capacity or disk ownership if startup rollback left a live VM.
    async fn stop_partial_start(&self, id: &str) -> HostResult<()> {
        if let Some(current) = self.store.get_by_id(id)?
            && self.backend.is_alive(&current).await
        {
            self.backend.stop_cold(&current).await?;
        }
        Ok(())
    }

    async fn commit_start(
        &self,
        rec: &SandboxRecord,
        machine: MachineSize,
        started: StartedVm,
    ) -> HostResult<()> {
        if let Err(err) = self.store.update_running(
            &rec.id,
            machine,
            started.pid,
            started.pid_identity.as_deref(),
            self.now_ms(),
        ) {
            let mut live = rec.clone();
            live.pid = Some(started.pid);
            live.pid_identity = started.pid_identity;
            self.backend.stop_cold(&live).await?;
            return Err(err);
        }
        Ok(())
    }

    async fn boot_reserved(&self, rec: &SandboxRecord, machine: MachineSize) -> HostResult<()> {
        let spec = StartVmSpec {
            sandbox_id: rec.id.clone(),
            machine,
            rootfs_path: rec.rootfs_path.clone(),
            tap_name: rec.tap_name.clone(),
            host_ip: rec.host_ip.clone(),
            guest_ip: rec.guest_ip.clone(),
            guest_mac: rec.guest_mac.clone(),
            env_file_b64: rec.env_file_b64.clone(),
        };
        let started = self.backend.start_cold(&spec).await?;
        self.commit_start(rec, machine, started).await
    }

    async fn restart_reserved(
        &self,
        rec: SandboxRecord,
        machine: MachineSize,
    ) -> HostResult<ActionResponse> {
        if let Err(e) = self.boot_reserved(&rec, machine).await {
            self.stop_partial_start(&rec.id).await?;
            self.store
                .update_error(&rec.id, &e.to_string(), self.now_ms())?;
            return Err(e);
        }
        Ok(ActionResponse {
            sandbox_id: rec.id,
            state: SandboxState::Ready,
            stopped_at: None,
        })
    }

    pub async fn get(&self, sandbox_id: &str) -> HostResult<SandboxInfoResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.locks.acquire(sandbox_id);
        let _guard = lock.mutex.lock().await;
        let Some(mut rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        if rec.state == SandboxState::Ready && !self.backend.is_alive(&rec).await {
            let now = self.now_ms();
            self.store.update_stopped(&rec.id, rec.has_snapshot, now)?;
            rec.state = SandboxState::Stopped;
            rec.stopped_at_ms = Some(now);
        }
        Ok(SandboxInfoResponse {
            sandbox_id: rec.id,
            state: rec.state,
            machine: rec.machine,
            created_at: rec.created_at_ms,
            stopped_at: rec.stopped_at_ms,
            error: rec.error,
            has_snapshot: rec.has_snapshot,
        })
    }

    pub async fn suspend(&self, sandbox_id: &str) -> HostResult<ActionResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.locks.acquire(sandbox_id);
        let _guard = lock.mutex.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        if rec.state == SandboxState::Stopped {
            return Ok(ActionResponse {
                sandbox_id: rec.id,
                state: SandboxState::Stopped,
                stopped_at: rec.stopped_at_ms,
            });
        }

        let now = self.now_ms();
        if self.backend.is_alive(&rec).await {
            // Fail closed if the LVM thinpool is above safe utilization before snapshotting.
            self.storage.check_thin_pool_health().await?;

            match self.backend.suspend_to_snapshot(&rec).await {
                Ok(()) => {
                    self.store.update_stopped(&rec.id, true, now)?;
                    info!(sandbox_id = %rec.id, "suspended microVM to RAM snapshot");
                    return Ok(ActionResponse {
                        sandbox_id: rec.id,
                        state: SandboxState::Stopped,
                        stopped_at: Some(now),
                    });
                }
                Err(e) => {
                    warn!(sandbox_id = %rec.id, error = %e, "snapshot suspend failed; falling back to cold stop");
                    self.backend.stop_cold(&rec).await?;
                    remove_snapshot_files(&rec.snapshot_dir).await;
                    self.store.update_stopped(&rec.id, false, now)?;
                    return Ok(ActionResponse {
                        sandbox_id: rec.id,
                        state: SandboxState::Stopped,
                        stopped_at: Some(now),
                    });
                }
            }
        }

        self.store.update_stopped(&rec.id, rec.has_snapshot, now)?;
        Ok(ActionResponse {
            sandbox_id: rec.id,
            state: SandboxState::Stopped,
            stopped_at: Some(now),
        })
    }

    pub async fn stop(&self, sandbox_id: &str) -> HostResult<ActionResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.locks.acquire(sandbox_id);
        let _guard = lock.mutex.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        if rec.state != SandboxState::Stopped || self.backend.is_alive(&rec).await {
            self.backend.stop_cold(&rec).await?;
        }
        remove_snapshot_files(&rec.snapshot_dir).await;
        let now = self.now_ms();
        self.store.update_stopped(&rec.id, false, now)?;
        Ok(ActionResponse {
            sandbox_id: rec.id,
            state: SandboxState::Stopped,
            stopped_at: Some(now),
        })
    }

    pub async fn resume(
        &self,
        sandbox_id: &str,
        req: ResumeSandboxRequest,
    ) -> HostResult<ActionResponse> {
        validate_sandbox_id(sandbox_id)?;
        let requested_machine = match req.machine.as_deref() {
            Some(m) if !m.trim().is_empty() => Some(MachineSize::parse(m)?),
            _ => None,
        };

        let lock = self.locks.acquire(sandbox_id);
        let _guard = lock.mutex.lock().await;

        let Some(initial) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        let target_machine = requested_machine.unwrap_or(initial.machine);
        let machine_changed = target_machine != initial.machine;

        if initial.state == SandboxState::Ready
            && !machine_changed
            && self.backend.is_alive(&initial).await
        {
            return Ok(ActionResponse {
                sandbox_id: initial.id,
                state: SandboxState::Ready,
                stopped_at: None,
            });
        }

        let now = self.now_ms();
        let rec = {
            let _alloc_guard = self.alloc_lock.lock().await;
            self.store.reserve_existing_for_start(
                sandbox_id,
                target_machine,
                self.capacity_limits(),
                now,
            )?
        };

        // Never replace a TAP while a live guest is attached to it.
        let stopped_live_vm = self.backend.is_alive(&rec).await;
        if stopped_live_vm && let Err(e) = self.backend.stop_cold(&rec).await {
            self.store.restore_state(&rec, false, now)?;
            return Err(e);
        }
        self.network.remove_tap(&rec.network()).await;
        if let Err(e) = self.network.ensure_tap(&rec.network()).await {
            self.store.restore_state(&rec, stopped_live_vm, now)?;
            return Err(e);
        }

        // Fast path: restore RAM snapshot directly when machine size hasn't changed.
        if !machine_changed && rec.has_snapshot {
            match self.backend.resume_from_snapshot(&rec).await {
                Ok(started) => {
                    self.commit_start(&rec, target_machine, started).await?;
                    info!(sandbox_id = %rec.id, "resumed microVM from RAM snapshot");
                    return Ok(ActionResponse {
                        sandbox_id: rec.id,
                        state: SandboxState::Ready,
                        stopped_at: None,
                    });
                }
                Err(e) => {
                    self.stop_partial_start(&rec.id).await?;
                    warn!(sandbox_id = %rec.id, error = %e, "snapshot restore failed; falling back to cold boot");
                    remove_snapshot_files(&rec.snapshot_dir).await;
                }
            }
        }

        if machine_changed {
            if let Err(e) = self
                .storage
                .resize_disk(
                    &rec.id,
                    &rec.rootfs_path,
                    rec.machine,
                    target_machine,
                    self.backend.is_mock(),
                )
                .await
            {
                self.store.restore_state(&rec, stopped_live_vm, now)?;
                return Err(e);
            }
            remove_snapshot_files(&rec.snapshot_dir).await;
        }

        self.restart_reserved(rec, target_machine).await
    }

    pub async fn reset(&self, sandbox_id: &str) -> HostResult<ActionResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.locks.acquire(sandbox_id);
        let _guard = lock.mutex.lock().await;

        let Some(existing) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };

        let now = self.now_ms();
        // Enforce host capacity check + atomic `Provisioning` reservation BEFORE stopping
        // or starting anything (prevents stopped VMs from bypassing capacity caps on reset).
        let rec = {
            let _alloc_guard = self.alloc_lock.lock().await;
            self.store.reserve_existing_for_start(
                sandbox_id,
                existing.machine,
                self.capacity_limits(),
                now,
            )?
        };

        if let Err(e) = self.backend.stop_cold(&rec).await {
            self.store.restore_state(&rec, false, now)?;
            return Err(e);
        }
        remove_snapshot_files(&rec.snapshot_dir).await;
        self.network.remove_tap(&rec.network()).await;
        if let Err(e) = self.network.ensure_tap(&rec.network()).await {
            self.store.update_error(&rec.id, &e.to_string(), now)?;
            return Err(e);
        }

        self.restart_reserved(rec, existing.machine).await
    }

    pub async fn clear_bootstrap(&self, sandbox_id: &str) -> HostResult<ClearBootstrapResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.locks.acquire(sandbox_id);
        let _guard = lock.mutex.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        // Propagate MMDS wipe errors so HTTP 200 `{ cleared: true }` is NEVER returned and
        // SQLite `env_file_b64` is NEVER cleared while secrets remain readable in MMDS.
        self.backend.clear_mmds(&rec).await?;
        self.store.clear_bootstrap(&rec.id, self.now_ms())?;
        Ok(ClearBootstrapResponse {
            sandbox_id: rec.id,
            cleared: true,
        })
    }

    pub async fn delete(&self, sandbox_id: &str) -> HostResult<DeleteResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.locks.acquire(sandbox_id);
        let _guard = lock.mutex.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Ok(DeleteResponse {
                sandbox_id: sandbox_id.to_string(),
                deleted: true,
            });
        };

        self.backend.stop_cold(&rec).await?;
        self.store.update_stopped(&rec.id, false, self.now_ms())?;
        remove_snapshot_files(&rec.snapshot_dir).await;
        self.network.remove_tap(&rec.network()).await;
        self.storage.delete_disk(&rec.id, &rec.rootfs_path).await?;
        self.store.delete(&rec.id)?;
        info!(sandbox_id = %rec.id, "deleted Firecracker microVM");
        Ok(DeleteResponse {
            sandbox_id: rec.id,
            deleted: true,
        })
    }

    pub async fn usage(
        &self,
        sandbox_id: &str,
        since_ms: i64,
        until_ms: i64,
    ) -> HostResult<UsageResponse> {
        validate_sandbox_id(sandbox_id)?;
        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        let now = self.now_ms();
        let running = rec.state == SandboxState::Ready && self.backend.is_alive(&rec).await;
        let intervals = self.store.run_intervals(&rec.id)?;

        let mut billed_seconds = 0.0f64;
        let mut dollars = 0.0f64;
        for interval in intervals {
            let end = interval.stopped_at_ms.unwrap_or(now);
            let overlap_start = interval.started_at_ms.max(since_ms);
            let overlap_end = end.min(until_ms);
            if overlap_end > overlap_start {
                let raw_secs = ((overlap_end - overlap_start) / 1000) as f64;
                let profile = interval.machine.profile();
                billed_seconds += raw_secs * profile.credit_multiplier;
                dollars += (raw_secs / 3600.0) * profile.hourly_usd;
            }
        }
        Ok(UsageResponse {
            seconds: billed_seconds.round() as u64,
            dollars: (dollars * 10_000.0).round() / 10_000.0,
            machine: rec.machine,
            running,
        })
    }

    pub async fn list(&self) -> HostResult<ListSandboxesResponse> {
        let rows = self.store.list()?;
        let sandboxes = rows
            .into_iter()
            .map(|r| ListedSandboxDto {
                sandbox_id: r.id,
                state: r.state,
                machine: r.machine,
                created_at: r.created_at_ms,
            })
            .collect();
        Ok(ListSandboxesResponse { sandboxes })
    }

    pub fn health(&self) -> HealthResponse {
        let running_vms = self.store.ready_count().unwrap_or(0);
        HealthResponse {
            ok: true,
            host_id: self.config.host_id.clone(),
            running_vms,
        }
    }

    pub fn host_status(&self) -> HostResult<HostStatusResponse> {
        let rows = self.store.list()?;
        let mut running_vms = 0usize;
        let mut suspended_vms = 0usize;
        let mut allocated_vcpus = 0u32;
        let mut allocated_memory_mib = 0u32;
        for r in &rows {
            if r.state == SandboxState::Ready {
                running_vms += 1;
                let p = r.machine.profile();
                allocated_vcpus += p.vcpus;
                allocated_memory_mib += p.memory_mib;
            } else if r.state == SandboxState::Stopped && r.has_snapshot {
                suspended_vms += 1;
            }
        }
        Ok(HostStatusResponse {
            ok: true,
            host_id: self.config.host_id.clone(),
            backend: match self.config.backend_mode {
                BackendMode::Firecracker => "firecracker".to_string(),
                BackendMode::Mock => "mock".to_string(),
            },
            storage: serde_json::to_string(&self.config.storage_mode)
                .unwrap_or_else(|_| "\"unknown\"".to_string())
                .trim_matches('"')
                .to_string(),
            running_vms,
            suspended_vms,
            total_vms: rows.len(),
            allocated_vcpus,
            max_vcpus: self.config.max_vcpus,
            allocated_memory_mib,
            max_memory_mib: self.config.max_memory_mib,
            max_running_vms: self.config.max_running_vms,
        })
    }
}

fn validate_env_b64(raw: &str) -> HostResult<()> {
    if raw.is_empty() || raw.len() > 32 * 1024 {
        return Err(HostError::bad_request(
            "invalid_env",
            "envFileB64 must be non-empty and <= 32 KiB",
        ));
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|_| HostError::bad_request("invalid_env", "envFileB64 is not valid base64"))?;
    let text = std::str::from_utf8(&decoded)
        .map_err(|_| HostError::bad_request("invalid_env", "envFileB64 must decode to UTF-8"))?;
    let has_entry = |key: &str| {
        text.lines().any(|line| {
            let line = line.trim_start();
            let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
            line.split_once('=').is_some_and(|(name, _)| name == key)
        })
    };
    if !(has_entry("CIELON_RUNNER_ENROLL") || has_entry("ZERON_RUNNER_ENROLL"))
        || !has_entry("CIELON_EDGE_URL")
    {
        return Err(HostError::bad_request(
            "invalid_env",
            "envFileB64 requires CIELON_RUNNER_ENROLL (or ZERON_RUNNER_ENROLL) and CIELON_EDGE_URL",
        ));
    }
    Ok(())
}

async fn remove_snapshot_files(snapshot_dir: &str) {
    if let Err(e) = tokio::fs::remove_dir_all(snapshot_dir).await
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!(dir = snapshot_dir, error = %e, "failed cleaning snapshot directory");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_requires_current_or_legacy_enrollment_and_edge_url() {
        let validate =
            |text: &str| validate_env_b64(&base64::engine::general_purpose::STANDARD.encode(text));
        let edge = "CIELON_EDGE_URL=https://example.com";
        for key in ["CIELON_RUNNER_ENROLL", "ZERON_RUNNER_ENROLL"] {
            assert!(validate(&format!("{key}=secret\n{edge}")).is_ok());
            assert!(validate(&format!("{key}=secret")).is_err());
        }
        assert!(validate(edge).is_err());
        assert!(validate(&format!("OTHER_CIELON_RUNNER_ENROLL=secret\n{edge}")).is_err());
    }
}
