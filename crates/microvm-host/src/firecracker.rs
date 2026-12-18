use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::Mutex;
use tracing::{debug, warn};

use crate::config::HostConfig;
use crate::error::{HostError, HostResult};
use crate::model::{MachineSize, SandboxRecord};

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

#[async_trait]
pub trait HypervisorBackend: Send + Sync {
    fn is_mock(&self) -> bool {
        false
    }

    async fn start_cold(&self, spec: &StartVmSpec) -> HostResult<u32>;
    async fn suspend_to_snapshot(&self, record: &SandboxRecord) -> HostResult<()>;
    async fn resume_from_snapshot(&self, record: &SandboxRecord) -> HostResult<u32>;
    async fn stop_cold(&self, record: &SandboxRecord) -> HostResult<()>;
    async fn clear_mmds(&self, record: &SandboxRecord) -> HostResult<()>;
    async fn is_alive(&self, record: &SandboxRecord) -> bool;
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
}

impl FirecrackerBackend {
    pub fn from_config(cfg: &HostConfig) -> Self {
        Self {
            firecracker_bin: cfg.firecracker_bin.clone(),
            jailer_bin: cfg.jailer_bin.clone(),
            jailer_uid: cfg.jailer_uid,
            jailer_gid: cfg.jailer_gid,
            kernel_path: cfg.kernel_path.clone(),
            run_dir: cfg.run_dir(),
            dns_servers: cfg.dns_servers.clone(),
            extra_boot_args: cfg.extra_boot_args.clone(),
        }
    }

    fn socket_path(&self, sandbox_id: &str) -> PathBuf {
        self.run_dir.join(format!("{sandbox_id}.sock"))
    }

    fn log_path(&self, sandbox_id: &str) -> PathBuf {
        self.run_dir.join(format!("{sandbox_id}.log"))
    }

    pub fn build_boot_args(&self, spec: &StartVmSpec) -> String {
        let dns1 = self.dns_servers.first().map(String::as_str).unwrap_or("1.1.1.1");
        let dns2 = self.dns_servers.get(1).map(String::as_str).unwrap_or("8.8.8.8");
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

    async fn spawn_firecracker(&self, sandbox_id: &str) -> HostResult<(u32, PathBuf)> {
        tokio::fs::create_dir_all(&self.run_dir)
            .await
            .map_err(|e| HostError::internal("run_dir", e.to_string(), false))?;
        let sock = self.socket_path(sandbox_id);
        let _ = tokio::fs::remove_file(&sock).await;
        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path(sandbox_id))
            .map_err(|e| HostError::internal("fc_log", e.to_string(), false))?;
        let stderr_file = log_file
            .try_clone()
            .map_err(|e| HostError::internal("fc_log_clone", e.to_string(), false))?;

        let mut cmd = if let Some(jailer) = &self.jailer_bin {
            let mut c = Command::new(jailer);
            c.args([
                "--id",
                sandbox_id,
                "--exec-file",
                self.firecracker_bin.to_str().unwrap_or("/usr/local/bin/firecracker"),
                "--uid",
                &self.jailer_uid.to_string(),
                "--gid",
                &self.jailer_gid.to_string(),
                "--",
                "--api-sock",
                sock.to_str().unwrap_or_default(),
            ]);
            c
        } else {
            let mut c = Command::new(&self.firecracker_bin);
            c.args([
                "--id",
                sandbox_id,
                "--api-sock",
                sock.to_str().unwrap_or_default(),
            ]);
            c
        };

        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::from(log_file))
            .stderr(std::process::Stdio::from(stderr_file));

        let child = cmd.spawn().map_err(|e| {
            HostError::internal(
                "firecracker_spawn",
                format!("Failed spawning Firecracker ({}): {e}", self.firecracker_bin.display()),
                false,
            )
        })?;
        let pid = child.id().ok_or_else(|| {
            HostError::internal("firecracker_pid", "Firecracker exited before reporting PID", true)
        })?;

        // Reap the child asynchronously so exited VMs never become zombies.
        tokio::spawn(async move {
            let mut c = child;
            let _ = c.wait().await;
        });

        // Wait for the Firecracker Unix API socket to accept connections (normally <15ms).
        for _ in 0..100 {
            if UnixStream::connect(&sock).await.is_ok() {
                return Ok((pid, sock));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        terminate_pid(pid).await;
        Err(HostError::internal(
            "firecracker_socket_timeout",
            format!("Firecracker API socket {} did not come up in time", sock.display()),
            true,
        ))
    }
}

#[async_trait]
impl HypervisorBackend for FirecrackerBackend {
    async fn start_cold(&self, spec: &StartVmSpec) -> HostResult<u32> {
        if !self.kernel_path.exists() {
            return Err(HostError::internal(
                "missing_kernel",
                format!("Kernel image not found at {}", self.kernel_path.display()),
                false,
            ));
        }

        let (pid, sock) = self.spawn_firecracker(&spec.sandbox_id).await?;
        let profile = spec.machine.profile();
        let boot_args = self.build_boot_args(spec);

        let setup = async {
            fc_api(
                &sock,
                Method::PUT,
                "/machine-config",
                &json!({
                    "vcpu_count": profile.vcpus,
                    "mem_size_mib": profile.memory_mib,
                    "smt": false,
                    "track_dirty_pages": true
                }),
            )
            .await?;

            fc_api(
                &sock,
                Method::PUT,
                "/boot-source",
                &json!({
                    "kernel_image_path": self.kernel_path,
                    "boot_args": boot_args
                }),
            )
            .await?;

            fc_api(
                &sock,
                Method::PUT,
                "/drives/rootfs",
                &json!({
                    "drive_id": "rootfs",
                    "path_on_host": spec.rootfs_path,
                    "is_root_device": true,
                    "is_read_only": false
                }),
            )
            .await?;

            fc_api(
                &sock,
                Method::PUT,
                "/network-interfaces/eth0",
                &json!({
                    "iface_id": "eth0",
                    "host_dev_name": spec.tap_name,
                    "guest_mac": spec.guest_mac
                }),
            )
            .await?;

            fc_api(
                &sock,
                Method::PUT,
                "/mmds/config",
                &json!({
                    "version": "V2",
                    "network_interfaces": ["eth0"],
                    "ipv4_address": "169.254.169.254"
                }),
            )
            .await?;

            if let Some(env_b64) = &spec.env_file_b64 {
                fc_api(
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
                )
                .await?;
            }

            fc_api(
                &sock,
                Method::PUT,
                "/actions",
                &json!({ "action_type": "InstanceStart" }),
            )
            .await?;
            Ok(())
        }
        .await;

        if let Err(e) = setup {
            terminate_pid(pid).await;
            let _ = tokio::fs::remove_file(&sock).await;
            return Err(e);
        }

        debug!(sandbox_id = %spec.sandbox_id, pid, "Firecracker microVM started");
        Ok(pid)
    }

    async fn suspend_to_snapshot(&self, record: &SandboxRecord) -> HostResult<()> {
        let sock = self.socket_path(&record.id);
        let snap_dir = PathBuf::from(&record.snapshot_dir);
        tokio::fs::create_dir_all(&snap_dir)
            .await
            .map_err(|e| HostError::internal("snapshot_dir", e.to_string(), false))?;
        let vmstate = snap_dir.join("vmstate");
        let mem = snap_dir.join("mem");
        let _ = tokio::fs::remove_file(&vmstate).await;
        let _ = tokio::fs::remove_file(&mem).await;

        fc_api(&sock, Method::PATCH, "/vm", &json!({ "state": "Paused" })).await?;
        fc_api(
            &sock,
            Method::PUT,
            "/snapshot/create",
            &json!({
                "snapshot_type": "Full",
                "snapshot_path": vmstate,
                "mem_file_path": mem
            }),
        )
        .await?;

        if let Some(pid) = record.pid {
            terminate_pid(pid).await;
        }
        let _ = tokio::fs::remove_file(&sock).await;
        Ok(())
    }

    async fn resume_from_snapshot(&self, record: &SandboxRecord) -> HostResult<u32> {
        let snap_dir = PathBuf::from(&record.snapshot_dir);
        let vmstate = snap_dir.join("vmstate");
        let mem = snap_dir.join("mem");
        if !vmstate.exists() || !mem.exists() {
            return Err(HostError::internal(
                "snapshot_missing",
                "MicroVM snapshot files missing",
                false,
            ));
        }

        let (pid, sock) = self.spawn_firecracker(&record.id).await?;
        let load = fc_api(
            &sock,
            Method::PUT,
            "/snapshot/load",
            &json!({
                "snapshot_path": vmstate,
                "mem_backend": {
                    "backend_path": mem,
                    "backend_type": "File"
                },
                "enable_diff_snapshots": false,
                "resume_vm": true
            }),
        )
        .await;

        if let Err(e) = load {
            terminate_pid(pid).await;
            let _ = tokio::fs::remove_file(&sock).await;
            return Err(e);
        }
        debug!(sandbox_id = %record.id, pid, "Firecracker microVM restored from RAM snapshot");
        Ok(pid)
    }

    async fn stop_cold(&self, record: &SandboxRecord) -> HostResult<()> {
        let sock = self.socket_path(&record.id);
        if let Some(pid) = record.pid
            && pid_alive(pid)
        {
            let _ = fc_api(
                &sock,
                Method::PUT,
                "/actions",
                &json!({ "action_type": "SendCtrlAltDel" }),
            )
            .await;
            for _ in 0..25 {
                if !pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if pid_alive(pid) {
                terminate_pid(pid).await;
            }
        }
        let _ = tokio::fs::remove_file(&sock).await;
        Ok(())
    }

    async fn clear_mmds(&self, record: &SandboxRecord) -> HostResult<()> {
        let sock = self.socket_path(&record.id);
        if !sock.exists() {
            return Ok(());
        }
        if let Err(e) = fc_api(
            &sock,
            Method::PUT,
            "/mmds",
            &json!({ "latest": { "meta-data": {} } }),
        )
        .await
        {
            warn!(sandbox_id = %record.id, error = %e, "clearing Firecracker MMDS failed");
        }
        Ok(())
    }

    async fn is_alive(&self, record: &SandboxRecord) -> bool {
        record.pid.is_some_and(pid_alive)
    }
}

async fn fc_api(sock: &Path, method: Method, path: &str, body: &Value) -> HostResult<()> {
    let stream = UnixStream::connect(sock).await.map_err(|e| {
        HostError::internal(
            "firecracker_connect",
            format!("Failed connecting to Firecracker socket {}: {e}", sock.display()),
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
    tokio::spawn(async move {
        if let Err(e) = conn.await {
            debug!(error = %e, "Firecracker UDS connection closed");
        }
    });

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

    let resp = sender.send_request(req).await.map_err(|e| {
        HostError::internal(
            "firecracker_request",
            format!("Firecracker API {path} failed: {e}"),
            true,
        )
    })?;
    let status = resp.status();
    let body_bytes = resp
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();
    if status != StatusCode::OK && status != StatusCode::NO_CONTENT {
        let msg = String::from_utf8_lossy(&body_bytes);
        return Err(HostError::internal(
            "firecracker_api_error",
            format!("Firecracker {path} returned {status}: {}", msg.trim()),
            status.is_server_error(),
        ));
    }
    Ok(())
}

pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) checks process existence without delivering a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

async fn terminate_pid(pid: u32) {
    #[cfg(unix)]
    {
        // SAFETY: sending SIGTERM / SIGKILL to a spawned child PID.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        for _ in 0..15 {
            if !pid_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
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

    async fn start_cold(&self, spec: &StartVmSpec) -> HostResult<u32> {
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
        Ok(pid)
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

    async fn resume_from_snapshot(&self, record: &SandboxRecord) -> HostResult<u32> {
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
        Ok(pid)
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
