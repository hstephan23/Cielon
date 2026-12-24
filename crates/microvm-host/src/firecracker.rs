use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::sync::Mutex;
use tracing::{debug, warn};

use crate::config::HostConfig;
use crate::error::{HostError, HostResult};
use crate::model::{MachineSize, SandboxRecord, validate_sandbox_id};
use crate::os::{ProcessExit, ProcessSignal, ProcessTable, RealProcessTable, SpawnSpec};

#[derive(Debug, Clone)]
pub struct StartVmSpec {
    pub sandbox_id: String,
    pub machine: MachineSize,
    pub rootfs_path: String,
    pub tap_name: String,
    pub host_ip: String,
    pub guest_ip: String,
    pub guest_mac: String,
    pub env_file_b64: Option<String>,
}

/// Process handle information returned when a microVM starts or resumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedVm {
    pub pid: u32,
    pub pid_identity: Option<String>,
}

/// Callback invoked by the child reaper when a Firecracker process exits unexpectedly
/// (i.e., not triggered by `stop_cold`, `suspend_to_snapshot`, or startup rollback).
pub type VmExitHandler = Arc<dyn Fn(String, StartedVm, ProcessExit) + Send + Sync>;
pub type VmSpawnHandler = Arc<dyn Fn(&str, u32, Option<&str>) -> HostResult<()> + Send + Sync>;

#[async_trait]
pub trait HypervisorBackend: Send + Sync {
    fn is_mock(&self) -> bool {
        false
    }

    fn set_exit_handler(&self, _handler: VmExitHandler) {}
    fn set_spawn_handler(&self, _handler: VmSpawnHandler) {}

    async fn start_cold(&self, spec: &StartVmSpec) -> HostResult<StartedVm>;
    async fn suspend_to_snapshot(&self, record: &SandboxRecord) -> HostResult<()>;
    async fn resume_from_snapshot(&self, record: &SandboxRecord) -> HostResult<StartedVm>;
    async fn stop_cold(&self, record: &SandboxRecord) -> HostResult<()>;
    async fn clear_mmds(&self, record: &SandboxRecord) -> HostResult<()>;
    async fn is_alive(&self, record: &SandboxRecord) -> bool;
}

/// Tunable timeouts for Firecracker socket startup, UDS REST API requests, and shutdown.
#[derive(Debug, Clone, Copy)]
pub struct FirecrackerTimeouts {
    pub socket_ready: Duration,
    pub socket_poll_interval: Duration,
    pub api_request: Duration,
    pub snapshot_request: Duration,
    pub graceful_stop: Duration,
    pub term_grace: Duration,
}

impl Default for FirecrackerTimeouts {
    fn default() -> Self {
        Self {
            socket_ready: Duration::from_secs(2),
            socket_poll_interval: Duration::from_millis(20),
            api_request: Duration::from_secs(10),
            snapshot_request: Duration::from_secs(30),
            graceful_stop: Duration::from_secs(5),
            term_grace: Duration::from_millis(1_500),
        }
    }
}

/// Resolved host & chroot paths when Firecracker runs inside `jailer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JailerLayout {
    pub chroot_base_dir: PathBuf,
    pub sandbox_jail_dir: PathBuf,
    pub chroot_root: PathBuf,
    pub host_socket_path: PathBuf,
    pub guest_socket_arg: String,
    pub host_kernel_staged: PathBuf,
    pub guest_kernel_path: String,
    pub host_rootfs_staged: PathBuf,
    pub guest_rootfs_path: String,
    pub host_snapshots_dir: PathBuf,
    pub guest_snapshot_vmstate: String,
    pub guest_snapshot_mem: String,
}

#[derive(Debug, Clone)]
struct ActiveProcess {
    pid: u32,
    identity: Option<String>,
    intentional_stop: bool,
}

/// Production Firecracker KVM backend speaking Firecracker's Unix-socket REST API.
pub struct FirecrackerBackend {
    firecracker_bin: PathBuf,
    jailer_bin: Option<PathBuf>,
    jailer_uid: u32,
    jailer_gid: u32,
    kernel_path: PathBuf,
    run_dir: PathBuf,
    dns_servers: Vec<String>,
    extra_boot_args: String,
    process_table: Arc<dyn ProcessTable>,
    timeouts: FirecrackerTimeouts,
    active: Arc<Mutex<HashMap<String, ActiveProcess>>>,
    spawn_handler: std::sync::Mutex<Option<VmSpawnHandler>>,
    exit_handler: Arc<std::sync::Mutex<Option<VmExitHandler>>>,
}

impl FirecrackerBackend {
    pub fn from_config(cfg: &HostConfig) -> Self {
        Self::with_process_table(cfg, Arc::new(RealProcessTable))
    }

    pub fn with_process_table(cfg: &HostConfig, process_table: Arc<dyn ProcessTable>) -> Self {
        Self {
            firecracker_bin: cfg.firecracker_bin.clone(),
            jailer_bin: cfg.jailer_bin.clone(),
            jailer_uid: cfg.jailer_uid,
            jailer_gid: cfg.jailer_gid,
            kernel_path: cfg.kernel_path.clone(),
            run_dir: cfg.run_dir(),
            dns_servers: cfg.dns_servers.clone(),
            extra_boot_args: cfg.extra_boot_args.clone(),
            process_table,
            timeouts: FirecrackerTimeouts::default(),
            active: Arc::new(Mutex::new(HashMap::new())),
            spawn_handler: std::sync::Mutex::new(None),
            exit_handler: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    pub fn with_timeouts(mut self, timeouts: FirecrackerTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Compute the deterministic jailer chroot directory layout for `sandbox_id` when
    /// `jailer_bin` is configured. Validates `sandbox_id` and binary paths so path
    /// traversal cannot escape the jailer chroot root.
    pub fn jailer_layout(&self, sandbox_id: &str) -> HostResult<Option<JailerLayout>> {
        let Some(jailer) = &self.jailer_bin else {
            return Ok(None);
        };
        validate_sandbox_id(sandbox_id)?;
        validate_safe_host_path(jailer, "jailer_bin")?;
        validate_safe_host_path(&self.firecracker_bin, "firecracker_bin")?;
        validate_safe_host_path(&self.run_dir, "run_dir")?;
        validate_safe_host_path(&self.kernel_path, "kernel_path")?;
        let exec_name = self
            .firecracker_bin
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty() && !n.contains('/') && *n != "." && *n != "..")
            .ok_or_else(|| {
                HostError::bad_request(
                    "invalid_firecracker_bin",
                    format!(
                        "Firecracker binary path '{}' has no valid executable name",
                        self.firecracker_bin.display()
                    ),
                )
            })?;
        let chroot_base_dir = self.run_dir.join("j");
        let sandbox_jail_dir = chroot_base_dir.join(exec_name).join(sandbox_id);
        let chroot_root = sandbox_jail_dir.join("root");
        let host_socket_path = chroot_root.join("run").join("fc.sock");
        let host_kernel_staged = chroot_root.join("vmlinux");
        let host_rootfs_staged = chroot_root.join("rootfs.ext4");
        let host_snapshots_dir = chroot_root.join("snapshots");

        Ok(Some(JailerLayout {
            chroot_base_dir,
            sandbox_jail_dir,
            chroot_root,
            host_socket_path,
            guest_socket_arg: "/run/fc.sock".to_string(),
            host_kernel_staged,
            guest_kernel_path: "/vmlinux".to_string(),
            host_rootfs_staged,
            guest_rootfs_path: "/rootfs.ext4".to_string(),
            host_snapshots_dir,
            guest_snapshot_vmstate: "/snapshots/vmstate".to_string(),
            guest_snapshot_mem: "/snapshots/mem".to_string(),
        }))
    }

    pub fn socket_path(&self, sandbox_id: &str) -> PathBuf {
        if let Ok(Some(layout)) = self.jailer_layout(sandbox_id) {
            return layout.host_socket_path;
        }
        self.run_dir.join(format!("{sandbox_id}.sock"))
    }

    fn log_path(&self, sandbox_id: &str) -> PathBuf {
        self.run_dir.join(format!("{sandbox_id}.log"))
    }

    pub fn build_boot_args(&self, spec: &StartVmSpec) -> String {
        let dns1 = self
            .dns_servers
            .first()
            .map(String::as_str)
            .unwrap_or("1.1.1.1");
        let dns2 = self
            .dns_servers
            .get(1)
            .map(String::as_str)
            .unwrap_or("8.8.8.8");
        let mut args = format!(
            "console=ttyS0 reboot=k panic=1 pci=off nomodules random.trust_cpu=on \
             root=/dev/vda rw ip={guest}::{host}:255.255.255.252::eth0:off:{dns1}:{dns2}",
            guest = spec.guest_ip,
            host = spec.host_ip,
        );
        let extra = self.extra_boot_args.trim();
        if !extra.is_empty() {
            args.push(' ');
            args.push_str(extra);
        }
        args
    }

    async fn stage_jailer_inputs(
        &self,
        layout: &JailerLayout,
        stage_kernel: bool,
        rootfs_path: &str,
    ) -> HostResult<()> {
        validate_safe_host_path(Path::new(rootfs_path), "rootfs_path")?;

        // Create a fresh tree. Never follow a leftover guest-controlled symlink.
        let run = layout.chroot_root.join("run");
        for dir in [
            &self.run_dir,
            &layout.chroot_base_dir,
            layout.sandbox_jail_dir.parent().unwrap(),
        ] {
            if dir.is_symlink() {
                return Err(HostError::bad_request(
                    "invalid_jailer_path",
                    "Jailer parent is a symlink",
                ));
            }
        }
        match tokio::fs::remove_dir_all(&layout.sandbox_jail_dir).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(stage_error(e)),
            _ => {}
        }
        tokio::fs::create_dir_all(&run).await.map_err(stage_error)?;
        tokio::fs::create_dir(&layout.host_snapshots_dir)
            .await
            .map_err(stage_error)?;
        self.assign_jailer_owner(&run)?;
        self.assign_jailer_owner(&layout.host_snapshots_dir)?;
        if stage_kernel {
            // Keep the host kernel independent of writable files inside the jail.
            tokio::fs::copy(&self.kernel_path, &layout.host_kernel_staged)
                .await
                .map_err(stage_error)?;
            self.assign_jailer_owner(&layout.host_kernel_staged)?;
        }
        stage_rootfs(Path::new(rootfs_path), &layout.host_rootfs_staged).await?;
        self.assign_jailer_owner(&layout.host_rootfs_staged)
    }

    fn assign_jailer_owner(&self, path: &Path) -> HostResult<()> {
        use std::os::unix::fs::{MetadataExt, chown};
        let meta = path.symlink_metadata().map_err(stage_error)?;
        if meta.is_symlink() {
            return Err(HostError::bad_request(
                "invalid_jailer_path",
                "Cannot chown a symlink",
            ));
        }
        if (meta.uid(), meta.gid()) != (self.jailer_uid, self.jailer_gid) {
            chown(path, Some(self.jailer_uid), Some(self.jailer_gid)).map_err(stage_error)?;
        }
        Ok(())
    }

    async fn cleanup_jailer_dir(&self, sandbox_id: &str) {
        if let Ok(Some(layout)) = self.jailer_layout(sandbox_id)
            && !self.run_dir.is_symlink()
            && !layout.chroot_base_dir.is_symlink()
            && !layout.sandbox_jail_dir.parent().unwrap().is_symlink()
            && let Err(e) = tokio::fs::remove_dir_all(&layout.sandbox_jail_dir).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warn!(
                sandbox_id,
                dir = %layout.sandbox_jail_dir.display(),
                error = %e,
                "failed cleaning jailer chroot directory"
            );
        }
    }

    async fn mark_intentional_stop(&self, sandbox_id: &str, pid: u32) {
        let mut map = self.active.lock().await;
        if let Some(entry) = map.get_mut(sandbox_id)
            && entry.pid == pid
        {
            entry.intentional_stop = true;
        }
    }

    async fn spawn_firecracker(&self, sandbox_id: &str) -> HostResult<(StartedVm, PathBuf)> {
        validate_sandbox_id(sandbox_id)?;
        tokio::fs::create_dir_all(&self.run_dir)
            .await
            .map_err(|e| HostError::internal("run_dir", e.to_string(), false))?;

        let (bin, args, host_sock) = if let Some(jailer_bin) = &self.jailer_bin {
            let layout = self.jailer_layout(sandbox_id)?.expect("jailer_bin is Some");
            let args = vec![
                "--id".to_string(),
                sandbox_id.to_string(),
                "--exec-file".to_string(),
                self.firecracker_bin.to_string_lossy().into_owned(),
                "--uid".to_string(),
                self.jailer_uid.to_string(),
                "--gid".to_string(),
                self.jailer_gid.to_string(),
                "--chroot-base-dir".to_string(),
                layout.chroot_base_dir.to_string_lossy().into_owned(),
                "--".to_string(),
                "--api-sock".to_string(),
                layout.guest_socket_arg.clone(),
            ];
            (jailer_bin.clone(), args, layout.host_socket_path)
        } else {
            let sock = self.run_dir.join(format!("{sandbox_id}.sock"));
            if let Err(e) = tokio::fs::remove_file(&sock).await
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(HostError::internal(
                    "firecracker_socket_cleanup",
                    e.to_string(),
                    true,
                ));
            }
            let args = vec![
                "--id".to_string(),
                sandbox_id.to_string(),
                "--api-sock".to_string(),
                sock.to_string_lossy().into_owned(),
            ];
            (self.firecracker_bin.clone(), args, sock)
        };

        let spawned = self
            .process_table
            .spawn(SpawnSpec {
                bin,
                args,
                log_path: self.log_path(sandbox_id),
                sandbox_id: sandbox_id.to_string(),
                socket_path: host_sock.clone(),
            })
            .await?;

        let pid = spawned.pid;
        let identity = spawned.identity.clone();
        {
            let mut map = self.active.lock().await;
            map.insert(
                sandbox_id.to_string(),
                ActiveProcess {
                    pid,
                    identity: identity.clone(),
                    intentional_stop: false,
                },
            );
        }

        // Reap the child asynchronously so exited VMs never become zombies, and notify
        // SQLite state management whenever Firecracker exits unexpectedly.
        let active = Arc::clone(&self.active);
        let exit_handler = Arc::clone(&self.exit_handler);
        let sid = sandbox_id.to_string();
        let exited_vm = StartedVm {
            pid,
            pid_identity: identity.clone(),
        };
        tokio::spawn(async move {
            let exit = match spawned.exit_rx.await {
                Ok(ex) => ex,
                Err(_) => ProcessExit {
                    code: None,
                    signal: None,
                },
            };
            let was_intentional = {
                let mut map = active.lock().await;
                match map.get(&sid) {
                    Some(entry) if entry.pid == pid && entry.identity == exited_vm.pid_identity => {
                        let intentional = entry.intentional_stop;
                        map.remove(&sid);
                        intentional
                    }
                    _ => true,
                }
            };
            if !was_intentional {
                // The next start unlinks stale sockets under the sandbox lock.
                // Unlinking here could race with a new generation's socket.
                let cb = exit_handler
                    .lock()
                    .expect("exit_handler mutex poisoned")
                    .clone();
                if let Some(handler) = cb {
                    handler(sid, exited_vm, exit);
                }
            }
        });

        let on_spawn = self.spawn_handler.lock().unwrap().clone();
        if let Some(handler) = on_spawn
            && let Err(e) = handler(sandbox_id, pid, identity.as_deref())
        {
            self.terminate_process(pid, sandbox_id, identity.as_deref())
                .await?;
            return Err(e);
        }

        // Wait for the Firecracker Unix API socket to accept connections (normally <15ms).
        let deadline = Instant::now() + self.timeouts.socket_ready;
        loop {
            if matches!(
                tokio::time::timeout_at(deadline.into(), UnixStream::connect(&host_sock)).await,
                Ok(Ok(_))
            ) {
                return Ok((
                    StartedVm {
                        pid,
                        pid_identity: identity,
                    },
                    host_sock,
                ));
            }
            if !self
                .process_table
                .is_same_process(pid, sandbox_id, identity.as_deref())
                .await
            {
                self.mark_intentional_stop(sandbox_id, pid).await;
                return Err(HostError::internal(
                    "firecracker_exited_early",
                    format!(
                        "Firecracker process (pid {pid}) exited before API socket {} became ready",
                        host_sock.display()
                    ),
                    true,
                ));
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(self.timeouts.socket_poll_interval).await;
        }

        self.mark_intentional_stop(sandbox_id, pid).await;
        self.terminate_process(pid, sandbox_id, identity.as_deref())
            .await?;
        let _ = tokio::fs::remove_file(&host_sock).await;
        Err(HostError::internal(
            "firecracker_socket_timeout",
            format!(
                "Firecracker API socket {} did not come up in time",
                host_sock.display()
            ),
            true,
        ))
    }

    async fn terminate_process(
        &self,
        pid: u32,
        sandbox_id: &str,
        expected_identity: Option<&str>,
    ) -> HostResult<()> {
        self.mark_intentional_stop(sandbox_id, pid).await;
        if !self
            .process_table
            .is_same_process(pid, sandbox_id, expected_identity)
            .await
        {
            warn!(
                sandbox_id,
                pid, "refusing to signal PID that no longer matches Firecracker process"
            );
            return Ok(());
        }
        if let Err(e) = self.process_table.signal(pid, ProcessSignal::Term).await {
            warn!(sandbox_id, pid, error = %e, "failed sending SIGTERM to Firecracker");
        }
        let deadline = Instant::now() + self.timeouts.term_grace;
        let poll = Duration::from_millis(25).min(self.timeouts.term_grace);
        while Instant::now() < deadline {
            if !self
                .process_table
                .is_same_process(pid, sandbox_id, expected_identity)
                .await
            {
                return Ok(());
            }
            tokio::time::sleep(poll).await;
        }
        // Re-verify process identity immediately before SIGKILL to prevent PID-reuse races.
        if self
            .process_table
            .is_same_process(pid, sandbox_id, expected_identity)
            .await
        {
            self.process_table.signal(pid, ProcessSignal::Kill).await?;
            let deadline = Instant::now() + Duration::from_secs(2);
            while self
                .process_table
                .is_same_process(pid, sandbox_id, expected_identity)
                .await
            {
                if Instant::now() >= deadline {
                    return Err(HostError::internal(
                        "firecracker_stop_failed",
                        "Process survived SIGKILL",
                        true,
                    ));
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        Ok(())
    }

    async fn fc_api(
        &self,
        sock: &Path,
        method: Method,
        path: &str,
        body: &Value,
        timeout: Duration,
    ) -> HostResult<()> {
        match tokio::time::timeout(timeout, fc_api_inner(sock, method, path, body)).await {
            Ok(res) => res,
            Err(_) => Err(HostError::internal(
                "firecracker_api_timeout",
                format!(
                    "Firecracker API {path} on {} timed out after {}ms",
                    sock.display(),
                    timeout.as_millis()
                ),
                true,
            )),
        }
    }
}

#[async_trait]
impl HypervisorBackend for FirecrackerBackend {
    fn set_spawn_handler(&self, handler: VmSpawnHandler) {
        *self.spawn_handler.lock().unwrap() = Some(handler);
    }

    fn set_exit_handler(&self, handler: VmExitHandler) {
        *self
            .exit_handler
            .lock()
            .expect("exit_handler mutex poisoned") = Some(handler);
    }

    async fn start_cold(&self, spec: &StartVmSpec) -> HostResult<StartedVm> {
        validate_sandbox_id(&spec.sandbox_id)?;
        if !self.kernel_path.exists() {
            return Err(HostError::internal(
                "missing_kernel",
                format!("Kernel image not found at {}", self.kernel_path.display()),
                false,
            ));
        }

        let jailer_layout = self.jailer_layout(&spec.sandbox_id)?;
        if let Some(layout) = &jailer_layout
            && let Err(e) = self
                .stage_jailer_inputs(layout, true, &spec.rootfs_path)
                .await
        {
            self.cleanup_jailer_dir(&spec.sandbox_id).await;
            return Err(e);
        }

        let (started, sock) = match self.spawn_firecracker(&spec.sandbox_id).await {
            Ok(pair) => pair,
            Err(e) => {
                self.cleanup_jailer_dir(&spec.sandbox_id).await;
                return Err(e);
            }
        };

        let profile = spec.machine.profile();
        let boot_args = self.build_boot_args(spec);
        let api_kernel_path = jailer_layout
            .as_ref()
            .map(|l| l.guest_kernel_path.clone())
            .unwrap_or_else(|| self.kernel_path.to_string_lossy().into_owned());
        let api_rootfs_path = jailer_layout
            .as_ref()
            .map(|l| l.guest_rootfs_path.clone())
            .unwrap_or_else(|| spec.rootfs_path.clone());

        let api_timeout = self.timeouts.api_request;
        let setup = async {
            self.fc_api(
                &sock,
                Method::PUT,
                "/machine-config",
                &json!({
                    "vcpu_count": profile.vcpus,
                    "mem_size_mib": profile.memory_mib,
                    "smt": false,
                    "track_dirty_pages": true
                }),
                api_timeout,
            )
            .await?;

            self.fc_api(
                &sock,
                Method::PUT,
                "/boot-source",
                &json!({
                    "kernel_image_path": api_kernel_path,
                    "boot_args": boot_args
                }),
                api_timeout,
            )
            .await?;

            self.fc_api(
                &sock,
                Method::PUT,
                "/drives/rootfs",
                &json!({
                    "drive_id": "rootfs",
                    "path_on_host": api_rootfs_path,
                    "is_root_device": true,
                    "is_read_only": false
                }),
                api_timeout,
            )
            .await?;

            self.fc_api(
                &sock,
                Method::PUT,
                "/network-interfaces/eth0",
                &json!({
                    "iface_id": "eth0",
                    "host_dev_name": spec.tap_name,
                    "guest_mac": spec.guest_mac
                }),
                api_timeout,
            )
            .await?;

            self.fc_api(
                &sock,
                Method::PUT,
                "/mmds/config",
                &json!({
                    "version": "V2",
                    "network_interfaces": ["eth0"],
                    "ipv4_address": "169.254.169.254"
                }),
                api_timeout,
            )
            .await?;

            if let Some(env_b64) = &spec.env_file_b64 {
                self.fc_api(
                    &sock,
                    Method::PUT,
                    "/mmds",
                    &json!({
                        "latest": {
                            "meta-data": {
                                "cielon-session-env": env_b64
                            }
                        }
                    }),
                    api_timeout,
                )
                .await?;
            }

            self.fc_api(
                &sock,
                Method::PUT,
                "/actions",
                &json!({ "action_type": "InstanceStart" }),
                api_timeout,
            )
            .await?;
            Ok(())
        }
        .await;

        if let Err(e) = setup {
            self.terminate_process(
                started.pid,
                &spec.sandbox_id,
                started.pid_identity.as_deref(),
            )
            .await?;
            let _ = tokio::fs::remove_file(&sock).await;
            self.cleanup_jailer_dir(&spec.sandbox_id).await;
            return Err(e);
        }

        debug!(sandbox_id = %spec.sandbox_id, pid = started.pid, "Firecracker microVM started");
        Ok(started)
    }

    async fn suspend_to_snapshot(&self, record: &SandboxRecord) -> HostResult<()> {
        let sock = self.socket_path(&record.id);
        let snap_dir = PathBuf::from(&record.snapshot_dir);
        if self.jailer_bin.is_some() {
            validate_safe_host_path(&snap_dir, "snapshot_dir")?;
        }
        tokio::fs::create_dir_all(&snap_dir)
            .await
            .map_err(|e| HostError::internal("snapshot_dir", e.to_string(), false))?;
        let vmstate = snap_dir.join("vmstate");
        let mem = snap_dir.join("mem");
        let _ = tokio::fs::remove_file(&vmstate).await;
        let _ = tokio::fs::remove_file(&mem).await;

        let jailer_layout = self.jailer_layout(&record.id)?;
        let (api_vmstate, api_mem) = if let Some(layout) = &jailer_layout {
            tokio::fs::create_dir_all(&layout.host_snapshots_dir)
                .await
                .map_err(|e| HostError::internal("jailer_snap_dir", e.to_string(), false))?;
            let _ = tokio::fs::remove_file(layout.host_snapshots_dir.join("vmstate")).await;
            let _ = tokio::fs::remove_file(layout.host_snapshots_dir.join("mem")).await;
            (
                layout.guest_snapshot_vmstate.clone(),
                layout.guest_snapshot_mem.clone(),
            )
        } else {
            (
                vmstate.to_string_lossy().into_owned(),
                mem.to_string_lossy().into_owned(),
            )
        };

        self.fc_api(
            &sock,
            Method::PATCH,
            "/vm",
            &json!({ "state": "Paused" }),
            self.timeouts.api_request,
        )
        .await?;
        self.fc_api(
            &sock,
            Method::PUT,
            "/snapshot/create",
            &json!({
                "snapshot_type": "Full",
                "snapshot_path": api_vmstate,
                "mem_file_path": api_mem
            }),
            self.timeouts.snapshot_request,
        )
        .await?;

        if let Some(layout) = &jailer_layout {
            let staged_vmstate = layout.host_snapshots_dir.join("vmstate");
            let staged_mem = layout.host_snapshots_dir.join("mem");
            stage_snapshot(&staged_vmstate, &vmstate).await?;
            stage_snapshot(&staged_mem, &mem).await?;
        }

        if let Some(pid) = record.pid {
            self.terminate_process(pid, &record.id, record.pid_identity.as_deref())
                .await?;
        }
        let _ = tokio::fs::remove_file(&sock).await;
        self.cleanup_jailer_dir(&record.id).await;
        Ok(())
    }

    async fn resume_from_snapshot(&self, record: &SandboxRecord) -> HostResult<StartedVm> {
        let snap_dir = PathBuf::from(&record.snapshot_dir);
        if self.jailer_bin.is_some() {
            validate_safe_host_path(&snap_dir, "snapshot_dir")?;
        }
        let vmstate = snap_dir.join("vmstate");
        let mem = snap_dir.join("mem");
        if !vmstate.exists() || !mem.exists() {
            return Err(HostError::internal(
                "snapshot_missing",
                "MicroVM snapshot files missing",
                false,
            ));
        }

        let jailer_layout = self.jailer_layout(&record.id)?;
        let (api_vmstate, api_mem) = if let Some(layout) = &jailer_layout {
            if let Err(e) = self
                .stage_jailer_inputs(layout, false, &record.rootfs_path)
                .await
            {
                self.cleanup_jailer_dir(&record.id).await;
                return Err(e);
            }
            let staged_vmstate = layout.host_snapshots_dir.join("vmstate");
            let staged_mem = layout.host_snapshots_dir.join("mem");
            if let Err(e) = stage_snapshot(&vmstate, &staged_vmstate).await {
                self.cleanup_jailer_dir(&record.id).await;
                return Err(e);
            }
            if let Err(e) = stage_snapshot(&mem, &staged_mem).await {
                self.cleanup_jailer_dir(&record.id).await;
                return Err(e);
            }
            (
                layout.guest_snapshot_vmstate.clone(),
                layout.guest_snapshot_mem.clone(),
            )
        } else {
            (
                vmstate.to_string_lossy().into_owned(),
                mem.to_string_lossy().into_owned(),
            )
        };

        let (started, sock) = match self.spawn_firecracker(&record.id).await {
            Ok(pair) => pair,
            Err(e) => {
                self.cleanup_jailer_dir(&record.id).await;
                return Err(e);
            }
        };

        let load = self
            .fc_api(
                &sock,
                Method::PUT,
                "/snapshot/load",
                &json!({
                    "snapshot_path": api_vmstate,
                    "mem_backend": {
                        "backend_path": api_mem,
                        "backend_type": "File"
                    },
                    "enable_diff_snapshots": false,
                    "resume_vm": true
                }),
                self.timeouts.snapshot_request,
            )
            .await;

        if let Err(e) = load {
            self.terminate_process(started.pid, &record.id, started.pid_identity.as_deref())
                .await?;
            let _ = tokio::fs::remove_file(&sock).await;
            self.cleanup_jailer_dir(&record.id).await;
            return Err(e);
        }
        debug!(sandbox_id = %record.id, pid = started.pid, "Firecracker microVM restored from RAM snapshot");
        Ok(started)
    }

    async fn stop_cold(&self, record: &SandboxRecord) -> HostResult<()> {
        let sock = self.socket_path(&record.id);
        if let Some(pid) = record.pid
            && self
                .process_table
                .is_same_process(pid, &record.id, record.pid_identity.as_deref())
                .await
        {
            self.mark_intentional_stop(&record.id, pid).await;
            if sock.exists() {
                let _ = self
                    .fc_api(
                        &sock,
                        Method::PUT,
                        "/actions",
                        &json!({ "action_type": "SendCtrlAltDel" }),
                        self.timeouts.api_request,
                    )
                    .await;
            }
            let deadline = Instant::now() + self.timeouts.graceful_stop;
            let poll = Duration::from_millis(25).min(self.timeouts.graceful_stop);
            while Instant::now() < deadline {
                if !self
                    .process_table
                    .is_same_process(pid, &record.id, record.pid_identity.as_deref())
                    .await
                {
                    break;
                }
                tokio::time::sleep(poll).await;
            }
            if self
                .process_table
                .is_same_process(pid, &record.id, record.pid_identity.as_deref())
                .await
            {
                self.terminate_process(pid, &record.id, record.pid_identity.as_deref())
                    .await?;
            }
        }
        let _ = tokio::fs::remove_file(&sock).await;
        self.cleanup_jailer_dir(&record.id).await;
        Ok(())
    }

    async fn clear_mmds(&self, record: &SandboxRecord) -> HostResult<()> {
        let sock = self.socket_path(&record.id);
        let alive = self.is_alive(record).await;
        if !alive {
            return Err(HostError::conflict(
                "firecracker_not_running",
                "Cannot verify an MMDS wipe without a running VM",
                true,
            ));
        }
        if !sock.exists() {
            return Err(HostError::internal(
                "firecracker_socket_missing",
                format!(
                    "Firecracker VM '{}' is running but API socket {} is missing; MMDS secrets may still be exposed",
                    record.id,
                    sock.display()
                ),
                true,
            ));
        }
        self.fc_api(
            &sock,
            Method::PUT,
            "/mmds",
            &json!({ "latest": { "meta-data": {} } }),
            self.timeouts.api_request,
        )
        .await
    }

    async fn is_alive(&self, record: &SandboxRecord) -> bool {
        match record.pid {
            Some(pid) => {
                self.process_table
                    .is_same_process(pid, &record.id, record.pid_identity.as_deref())
                    .await
            }
            None => false,
        }
    }
}

fn validate_safe_host_path(path: &Path, label: &str) -> HostResult<()> {
    if !path.is_absolute() || path.to_str().is_none() || path.file_name().is_none() {
        return Err(HostError::bad_request(
            "invalid_jailer_path",
            format!("{label} '{}' must be an absolute path", path.display()),
        ));
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(HostError::bad_request(
                "invalid_jailer_path",
                format!(
                    "{label} '{}' must not contain '..' segments",
                    path.display()
                ),
            ));
        }
    }
    Ok(())
}

fn stage_error(e: std::io::Error) -> HostError {
    HostError::internal(
        "jailer_stage",
        format!("Failed staging jailer files: {e}"),
        false,
    )
}

// A copy of a writable rootfs would lose all guest writes on jail cleanup.
// Use the original inode or a device node with the same major/minor numbers.
async fn stage_rootfs(src: &Path, dst: &Path) -> HostResult<()> {
    let meta = tokio::fs::metadata(src).await.map_err(stage_error)?;
    if meta.is_file() && !src.is_symlink() {
        return tokio::fs::hard_link(src, dst).await.map_err(stage_error);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        if meta.file_type().is_block_device() && src.starts_with("/dev") {
            let name = std::ffi::CString::new(dst.as_os_str().as_bytes())
                .map_err(|_| HostError::bad_request("invalid_jailer_path", "NUL in rootfs path"))?;
            // SAFETY: name is NUL-terminated and rdev comes from the configured block device.
            if unsafe { libc::mknod(name.as_ptr(), libc::S_IFBLK | 0o600, meta.rdev()) } != 0 {
                return Err(stage_error(std::io::Error::last_os_error()));
            }
            return Ok(());
        }
    }
    Err(HostError::bad_request(
        "invalid_jailer_path",
        "Expected a regular rootfs or a /dev block device",
    ))
}

async fn stage_snapshot(src: &Path, dst: &Path) -> HostResult<()> {
    validate_safe_host_path(src, "snapshot source")?;
    validate_safe_host_path(dst, "snapshot destination")?;
    if !src.symlink_metadata().map_err(stage_error)?.is_file() {
        return Err(HostError::bad_request(
            "invalid_jailer_path",
            "Expected a regular snapshot file",
        ));
    }
    match tokio::fs::hard_link(src, dst).await {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            tokio::fs::copy(src, dst).await.map_err(stage_error)?;
            Ok(())
        }
        Err(e) => Err(stage_error(e)),
    }
}

async fn fc_api_inner(sock: &Path, method: Method, path: &str, body: &Value) -> HostResult<()> {
    let stream = UnixStream::connect(sock).await.map_err(|e| {
        HostError::internal(
            "firecracker_connect",
            format!(
                "Failed connecting to Firecracker socket {}: {e}",
                sock.display()
            ),
            true,
        )
    })?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| {
            HostError::internal(
                "firecracker_handshake",
                format!("Firecracker HTTP handshake failed: {e}"),
                true,
            )
        })?;
    let payload = serde_json::to_vec(body)
        .map_err(|e| HostError::internal("json_encode", e.to_string(), false))?;
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(payload)))
        .map_err(|e| HostError::internal("request_build", e.to_string(), false))?;

    // Poll the connection in this future so a timeout drops the UDS as well.
    let fetch = async {
        let resp = sender.send_request(req).await.map_err(|e| {
            HostError::internal(
                "firecracker_request",
                format!("Firecracker API {path} failed: {e}"),
                true,
            )
        })?;
        let status = resp.status();
        let body_bytes = Limited::new(resp.into_body(), 64 * 1024)
            .collect()
            .await
            .map(|c| c.to_bytes())
            .map_err(|e| HostError::internal("firecracker_response", e.to_string(), true))?;
        if status != StatusCode::OK && status != StatusCode::NO_CONTENT {
            let msg = if path == "/mmds" {
                std::borrow::Cow::Borrowed("MMDS update failed")
            } else {
                String::from_utf8_lossy(&body_bytes)
            };
            return Err(HostError::internal(
                "firecracker_api_error",
                format!("Firecracker {path} returned {status}: {}", msg.trim()),
                status.is_server_error(),
            ));
        }
        Ok(())
    };
    tokio::pin!(fetch);
    tokio::select! {
        response = &mut fetch => response,
        _ = conn => fetch.await,
    }
}

pub fn pid_alive(pid: u32) -> bool {
    crate::os::os_pid_alive(pid)
}

// ── In-memory MockBackend for deterministic unit/integration tests ──────────

#[derive(Debug, Clone)]
pub struct MockVmState {
    pub pid: u32,
    pub running: bool,
    pub mmds_env: Option<String>,
    pub snapshot_saved: bool,
    pub resume_from_snapshot_count: u32,
    pub cold_start_count: u32,
}

#[derive(Default)]
pub struct MockBackend {
    next_pid: Mutex<u32>,
    pub vms: Arc<Mutex<HashMap<String, MockVmState>>>,
}

impl MockBackend {
    pub fn new() -> Self {
        Self {
            next_pid: Mutex::new(10_000),
            vms: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    async fn alloc_pid(&self) -> u32 {
        let mut guard = self.next_pid.lock().await;
        let pid = *guard;
        *guard += 1;
        pid
    }
}

#[async_trait]
impl HypervisorBackend for MockBackend {
    fn is_mock(&self) -> bool {
        true
    }

    async fn start_cold(&self, spec: &StartVmSpec) -> HostResult<StartedVm> {
        let pid = self.alloc_pid().await;
        let mut vms = self.vms.lock().await;
        let cold_count = vms.get(&spec.sandbox_id).map_or(0, |v| v.cold_start_count) + 1;
        let resume_count = vms
            .get(&spec.sandbox_id)
            .map_or(0, |v| v.resume_from_snapshot_count);
        vms.insert(
            spec.sandbox_id.clone(),
            MockVmState {
                pid,
                running: true,
                mmds_env: spec.env_file_b64.clone(),
                snapshot_saved: false,
                resume_from_snapshot_count: resume_count,
                cold_start_count: cold_count,
            },
        );
        Ok(StartedVm {
            pid,
            pid_identity: Some(format!("mock-{pid}")),
        })
    }

    async fn suspend_to_snapshot(&self, record: &SandboxRecord) -> HostResult<()> {
        let snap_dir = PathBuf::from(&record.snapshot_dir);
        tokio::fs::create_dir_all(&snap_dir)
            .await
            .map_err(|e| HostError::internal("snapshot_dir", e.to_string(), false))?;
        tokio::fs::write(snap_dir.join("vmstate"), b"mock-vmstate")
            .await
            .map_err(|e| HostError::internal("snapshot_write", e.to_string(), false))?;
        tokio::fs::write(snap_dir.join("mem"), b"mock-mem")
            .await
            .map_err(|e| HostError::internal("snapshot_write", e.to_string(), false))?;

        let mut vms = self.vms.lock().await;
        if let Some(vm) = vms.get_mut(&record.id) {
            vm.running = false;
            vm.snapshot_saved = true;
        }
        Ok(())
    }

    async fn resume_from_snapshot(&self, record: &SandboxRecord) -> HostResult<StartedVm> {
        let snap_dir = PathBuf::from(&record.snapshot_dir);
        if !snap_dir.join("vmstate").exists() || !snap_dir.join("mem").exists() {
            return Err(HostError::internal(
                "snapshot_missing",
                "Snapshot files not found",
                false,
            ));
        }
        let pid = self.alloc_pid().await;
        let mut vms = self.vms.lock().await;
        let entry = vms.entry(record.id.clone()).or_insert(MockVmState {
            pid,
            running: true,
            mmds_env: None,
            snapshot_saved: true,
            resume_from_snapshot_count: 0,
            cold_start_count: 0,
        });
        entry.pid = pid;
        entry.running = true;
        entry.resume_from_snapshot_count += 1;
        Ok(StartedVm {
            pid,
            pid_identity: Some(format!("mock-{pid}")),
        })
    }

    async fn stop_cold(&self, record: &SandboxRecord) -> HostResult<()> {
        let mut vms = self.vms.lock().await;
        if let Some(vm) = vms.get_mut(&record.id) {
            vm.running = false;
            vm.snapshot_saved = false;
        }
        Ok(())
    }

    async fn clear_mmds(&self, record: &SandboxRecord) -> HostResult<()> {
        let mut vms = self.vms.lock().await;
        if let Some(vm) = vms.get_mut(&record.id) {
            vm.mmds_env = None;
        }
        Ok(())
    }

    async fn is_alive(&self, record: &SandboxRecord) -> bool {
        let vms = self.vms.lock().await;
        vms.get(&record.id).is_some_and(|v| v.running)
    }
}
