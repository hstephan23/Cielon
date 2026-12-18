use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::config::{BackendMode, HostConfig};
use crate::error::{HostError, HostResult};
use crate::firecracker::{FirecrackerBackend, HypervisorBackend, MockBackend, StartVmSpec};
use crate::model::{
    ActionResponse, ClearBootstrapResponse, CreateSandboxRequest, CreateSandboxResponse,
    DeleteResponse, HealthResponse, HostStatusResponse, ListSandboxesResponse, ListedSandboxDto,
    MachineSize, ResumeSandboxRequest, SandboxInfoResponse, SandboxRecord, SandboxState,
    UsageResponse, sandbox_id_for_key, slot_network, validate_sandbox_id,
};
use crate::network::NetworkManager;
use crate::storage::StorageManager;
use crate::store::Store;

pub type ClockFn = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub struct SandboxManager {
    config: HostConfig,
    store: Store,
    storage: StorageManager,
    network: NetworkManager,
    backend: Arc<dyn HypervisorBackend>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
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
        let store = Store::open(&config.db_path())?;
        let storage = StorageManager::from_config(&config);
        let network = NetworkManager::new(config.uplink_iface.clone(), config.enable_network_setup);
        Ok(Self {
            config,
            store,
            storage,
            network,
            backend,
            locks: Mutex::new(HashMap::new()),
            now,
        })
    }

    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    pub fn now_ms(&self) -> i64 {
        (self.now)()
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

    /// Reconcile persisted sandboxes after daemon restart: any VM previously marked `ready`
    /// whose Firecracker process is gone transitions cleanly to `stopped` and closes its
    /// open billing interval.
    pub async fn reconcile_on_boot(&self) -> HostResult<()> {
        let now = self.now_ms();
        for rec in self.store.list()? {
            if rec.state == SandboxState::Ready && !self.backend.is_alive(&rec).await {
                warn!(sandbox_id = %rec.id, "reconcile: running microVM PID disappeared; marking stopped");
                let snap_exists = PathBuf::from(&rec.snapshot_dir).join("vmstate").exists()
                    && PathBuf::from(&rec.snapshot_dir).join("mem").exists();
                self.store.update_stopped(&rec.id, snap_exists, now)?;
            }
        }
        Ok(())
    }

    async fn sandbox_lock(&self, sandbox_id: &str) -> Arc<Mutex<()>> {
        let mut guard = self.locks.lock().await;
        guard
            .entry(sandbox_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn check_capacity(&self, additional: MachineSize, excluding_id: Option<&str>) -> HostResult<()> {
        let all = self.store.list()?;
        let mut running = 0usize;
        let mut vcpus = 0u32;
        let mut mem_mib = 0u32;
        for rec in &all {
            if Some(rec.id.as_str()) == excluding_id {
                continue;
            }
            if rec.state == SandboxState::Ready || rec.state == SandboxState::Provisioning {
                running += 1;
                let p = rec.machine.profile();
                vcpus += p.vcpus;
                mem_mib += p.memory_mib;
            }
        }
        let add = additional.profile();
        if running + 1 > self.config.max_running_vms {
            return Err(HostError::capacity(format!(
                "Host reached max running microVMs ({running}/{})",
                self.config.max_running_vms
            )));
        }
        if vcpus + add.vcpus > self.config.max_vcpus {
            return Err(HostError::capacity(format!(
                "Host vCPU capacity exhausted ({vcpus}+{} > {})",
                add.vcpus, self.config.max_vcpus
            )));
        }
        if mem_mib + add.memory_mib > self.config.max_memory_mib {
            return Err(HostError::capacity(format!(
                "Host memory capacity exhausted ({mem_mib}+{} MiB > {} MiB)",
                add.memory_mib, self.config.max_memory_mib
            )));
        }
        Ok(())
    }

    pub async fn create(&self, req: CreateSandboxRequest) -> HostResult<(CreateSandboxResponse, bool)> {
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
        let lock = self.sandbox_lock(&sandbox_id).await;
        let _guard = lock.lock().await;

        // Idempotent replay: return existing sandbox without spawning a duplicate.
        if let Some(existing) = self.store.get_by_idempotency_key(key)? {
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

        self.check_capacity(machine, None)?;
        let slot = self.store.allocate_free_slot()?;
        let net = slot_network(slot)?;
        let now = self.now_ms();
        let snapshot_dir = self
            .config
            .snapshots_dir()
            .join(&sandbox_id)
            .to_string_lossy()
            .into_owned();

        let rootfs_path = self
            .storage
            .provision_disk(&sandbox_id, machine, self.backend.is_mock())
            .await?;

        if let Err(e) = self.network.ensure_tap(&net).await {
            self.storage.delete_disk(&sandbox_id, &rootfs_path).await;
            return Err(e);
        }

        let record = SandboxRecord {
            id: sandbox_id.clone(),
            idempotency_key: key.to_string(),
            machine,
            state: SandboxState::Provisioning,
            slot,
            tap_name: net.tap_name.clone(),
            host_ip: net.host_ip.clone(),
            guest_ip: net.guest_ip.clone(),
            guest_mac: net.guest_mac.clone(),
            rootfs_path: rootfs_path.clone(),
            snapshot_dir,
            has_snapshot: false,
            pid: None,
            env_file_b64: Some(req.env_file_b64.clone()),
            created_at_ms: now,
            stopped_at_ms: None,
            updated_at_ms: now,
            error: None,
        };
        if let Err(e) = self.store.insert(&record) {
            self.network.remove_tap(&net).await;
            self.storage.delete_disk(&sandbox_id, &rootfs_path).await;
            return Err(e);
        }

        let spec = StartVmSpec {
            sandbox_id: sandbox_id.clone(),
            machine,
            rootfs_path: rootfs_path.clone(),
            tap_name: net.tap_name.clone(),
            host_ip: net.host_ip.clone(),
            guest_ip: net.guest_ip.clone(),
            guest_mac: net.guest_mac.clone(),
            env_file_b64: Some(req.env_file_b64),
        };

        match self.backend.start_cold(&spec).await {
            Ok(pid) => {
                self.store.update_running(&sandbox_id, machine, pid, now)?;
                info!(sandbox_id = %sandbox_id, machine = machine.as_str(), pid, "created Firecracker microVM");
                Ok((
                    CreateSandboxResponse {
                        sandbox_id,
                        state: SandboxState::Ready,
                        machine,
                        created_at: now,
                    },
                    true,
                ))
            }
            Err(e) => {
                let _ = self.store.delete(&sandbox_id);
                self.network.remove_tap(&net).await;
                self.storage.delete_disk(&sandbox_id, &rootfs_path).await;
                Err(e)
            }
        }
    }

    pub async fn get(&self, sandbox_id: &str) -> HostResult<SandboxInfoResponse> {
        validate_sandbox_id(sandbox_id)?;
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
        let lock = self.sandbox_lock(sandbox_id).await;
        let _guard = lock.lock().await;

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
                    let _ = self.backend.stop_cold(&rec).await;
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
        let lock = self.sandbox_lock(sandbox_id).await;
        let _guard = lock.lock().await;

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

        let lock = self.sandbox_lock(sandbox_id).await;
        let _guard = lock.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        let target_machine = requested_machine.unwrap_or(rec.machine);
        let machine_changed = target_machine != rec.machine;

        if rec.state == SandboxState::Ready
            && !machine_changed
            && self.backend.is_alive(&rec).await
        {
            return Ok(ActionResponse {
                sandbox_id: rec.id,
                state: SandboxState::Ready,
                stopped_at: None,
            });
        }

        self.check_capacity(target_machine, Some(&rec.id))?;
        self.network.ensure_tap(&rec.network()).await?;

        let now = self.now_ms();

        // Fast path: restore RAM snapshot directly when machine size hasn't changed.
        if !machine_changed && rec.has_snapshot {
            match self.backend.resume_from_snapshot(&rec).await {
                Ok(pid) => {
                    self.store.update_running(&rec.id, target_machine, pid, now)?;
                    info!(sandbox_id = %rec.id, pid, "resumed microVM from RAM snapshot");
                    return Ok(ActionResponse {
                        sandbox_id: rec.id,
                        state: SandboxState::Ready,
                        stopped_at: None,
                    });
                }
                Err(e) => {
                    warn!(sandbox_id = %rec.id, error = %e, "snapshot restore failed; falling back to cold boot");
                    remove_snapshot_files(&rec.snapshot_dir).await;
                }
            }
        }

        // Resize or cold boot path: stop if alive, drop stale snapshot, resize disk if needed.
        if self.backend.is_alive(&rec).await {
            self.backend.stop_cold(&rec).await?;
        }
        if machine_changed {
            remove_snapshot_files(&rec.snapshot_dir).await;
            self.storage
                .resize_disk(
                    &rec.id,
                    &rec.rootfs_path,
                    rec.machine,
                    target_machine,
                    self.backend.is_mock(),
                )
                .await?;
        }

        let spec = StartVmSpec {
            sandbox_id: rec.id.clone(),
            machine: target_machine,
            rootfs_path: rec.rootfs_path.clone(),
            tap_name: rec.tap_name.clone(),
            host_ip: rec.host_ip.clone(),
            guest_ip: rec.guest_ip.clone(),
            guest_mac: rec.guest_mac.clone(),
            env_file_b64: rec.env_file_b64.clone(),
        };
        let pid = match self.backend.start_cold(&spec).await {
            Ok(pid) => pid,
            Err(e) => {
                let _ = self.store.update_error(&rec.id, &e.to_string(), now);
                return Err(e);
            }
        };
        self.store.update_running(&rec.id, target_machine, pid, now)?;
        Ok(ActionResponse {
            sandbox_id: rec.id,
            state: SandboxState::Ready,
            stopped_at: None,
        })
    }

    pub async fn reset(&self, sandbox_id: &str) -> HostResult<ActionResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.sandbox_lock(sandbox_id).await;
        let _guard = lock.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        let _ = self.backend.stop_cold(&rec).await;
        remove_snapshot_files(&rec.snapshot_dir).await;
        self.network.ensure_tap(&rec.network()).await?;

        let now = self.now_ms();
        let spec = StartVmSpec {
            sandbox_id: rec.id.clone(),
            machine: rec.machine,
            rootfs_path: rec.rootfs_path.clone(),
            tap_name: rec.tap_name.clone(),
            host_ip: rec.host_ip.clone(),
            guest_ip: rec.guest_ip.clone(),
            guest_mac: rec.guest_mac.clone(),
            env_file_b64: rec.env_file_b64.clone(),
        };
        let pid = self.backend.start_cold(&spec).await?;
        self.store.update_running(&rec.id, rec.machine, pid, now)?;
        Ok(ActionResponse {
            sandbox_id: rec.id,
            state: SandboxState::Ready,
            stopped_at: None,
        })
    }

    pub async fn clear_bootstrap(&self, sandbox_id: &str) -> HostResult<ClearBootstrapResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.sandbox_lock(sandbox_id).await;
        let _guard = lock.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Err(HostError::not_found(sandbox_id));
        };
        self.backend.clear_mmds(&rec).await?;
        self.store.clear_bootstrap(&rec.id, self.now_ms())?;
        Ok(ClearBootstrapResponse {
            sandbox_id: rec.id,
            cleared: true,
        })
    }

    pub async fn delete(&self, sandbox_id: &str) -> HostResult<DeleteResponse> {
        validate_sandbox_id(sandbox_id)?;
        let lock = self.sandbox_lock(sandbox_id).await;
        let _guard = lock.lock().await;

        let Some(rec) = self.store.get_by_id(sandbox_id)? else {
            return Ok(DeleteResponse {
                sandbox_id: sandbox_id.to_string(),
                deleted: true,
            });
        };

        let _ = self.backend.stop_cold(&rec).await;
        remove_snapshot_files(&rec.snapshot_dir).await;
        self.network.remove_tap(&rec.network()).await;
        self.storage.delete_disk(&rec.id, &rec.rootfs_path).await;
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
        let running_vms = self
            .store
            .list()
            .map(|rows| rows.iter().filter(|r| r.state == SandboxState::Ready).count())
            .unwrap_or(0);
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
    if !text.contains("ZERON_RUNNER_ENROLL=") || !text.contains("CIELON_EDGE_URL=") {
        return Err(HostError::bad_request(
            "invalid_env",
            "envFileB64 is missing required ZERON_RUNNER_ENROLL or CIELON_EDGE_URL entries",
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
