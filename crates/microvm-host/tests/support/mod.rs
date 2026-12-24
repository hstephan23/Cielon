mod commands;
mod firecracker;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;
use cielon_microvm_host::{
    auth::{SIG_HEADER, TS_HEADER, sign_request},
    config::{BackendMode, HostConfig, StorageMode},
    firecracker::{FirecrackerBackend, FirecrackerTimeouts},
    manager::SandboxManager,
    model::SandboxRecord,
    network::NetworkManager,
    server::{ServerTimeouts, spawn_test_server_with_timeouts},
    storage::StorageManager,
};
use http::Request;
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

pub use commands::{FakeLvmRunner, FakeNetRunner};
pub use firecracker::FakeFirecrackerProcess;

pub const NOW: i64 = 1_700_000_000_000;
pub const SECRET: &str = "chaos-secret";
pub const CREATE: &str = "/v1/sandboxes";

pub fn config(tmp: &TempDir) -> HostConfig {
    let mut cfg = HostConfig::for_test(tmp.path().to_owned(), SECRET);
    cfg.storage_mode = StorageMode::LvmThin;
    cfg.lvm_vg = "vg".into();
    cfg.lvm_thin_pool = "session-pool".into();
    cfg.backend_mode = BackendMode::Firecracker;
    cfg.enable_network_setup = true;
    std::fs::create_dir_all(cfg.kernel_path.parent().unwrap()).unwrap();
    std::fs::write(&cfg.kernel_path, b"kernel").unwrap();
    cfg
}

pub fn create_body(key: &str, machine: &str) -> String {
    let env = base64::engine::general_purpose::STANDARD
        .encode("ZERON_RUNNER_ENROLL=secret\nCIELON_EDGE_URL=https://example.com\n");
    json!({"machine":machine,"idempotencyKey":key,"envFileB64":env}).to_string()
}

pub async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: &str,
    ts: i64,
) -> (u16, Value) {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header(TS_HEADER, ts.to_string())
        .header(
            SIG_HEADER,
            sign_request(SECRET, ts, method, path, body.as_bytes()),
        )
        .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
        .unwrap();
    let resp = sender.send_request(req).await.unwrap();
    let status = resp.status().as_u16();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&raw).unwrap())
}

pub struct Host {
    pub manager: Arc<SandboxManager>,
    pub lvm: Arc<FakeLvmRunner>,
    pub net: Arc<FakeNetRunner>,
    pub fc: Arc<FakeFirecrackerProcess>,
    pub addr: SocketAddr,
    server: JoinHandle<()>,
    _tmp: TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Host {
    pub async fn new() -> Self {
        Self::with(|_, _, _| {}).await
    }

    pub async fn with(
        customize: impl FnOnce(&mut HostConfig, &mut FirecrackerTimeouts, &mut ServerTimeouts),
    ) -> Self {
        // macOS TMPDIR can exceed sockaddr_un.sun_path even for short sandbox IDs.
        let tmp = TempDir::new_in("/tmp").unwrap();
        let mut cfg = config(&tmp);
        let mut fc_times = FirecrackerTimeouts {
            graceful_stop: Duration::ZERO,
            term_grace: Duration::ZERO,
            ..Default::default()
        };
        let mut http_times = ServerTimeouts::default();
        customize(&mut cfg, &mut fc_times, &mut http_times);
        let lvm = Arc::new(FakeLvmRunner::default());
        let net = Arc::new(FakeNetRunner::default());
        let fc = Arc::new(FakeFirecrackerProcess::default());
        let backend =
            FirecrackerBackend::with_process_table(&cfg, fc.clone()).with_timeouts(fc_times);
        let storage = StorageManager::with_runner(&cfg, lvm.clone());
        let network = NetworkManager::with_runner(cfg.uplink_iface.clone(), true, net.clone());
        let manager = Arc::new(
            SandboxManager::with_dependencies(
                cfg,
                storage,
                network,
                Arc::new(backend),
                Arc::new(|| NOW),
            )
            .unwrap(),
        );
        manager.init_host().await.unwrap();
        let (addr, server) = spawn_test_server_with_timeouts(manager.clone(), http_times)
            .await
            .unwrap();
        Self {
            manager,
            lvm,
            net,
            fc,
            addr,
            server,
            _tmp: tmp,
        }
    }

    pub async fn create(&self, key: &str) -> SandboxRecord {
        let (status, resp) =
            request(self.addr, "POST", CREATE, &create_body(key, "small"), NOW).await;
        assert_eq!(status, 201, "{resp}");
        self.record(resp["sandboxId"].as_str().unwrap())
    }

    pub fn record(&self, id: &str) -> SandboxRecord {
        self.manager.store().get_by_id(id).unwrap().unwrap()
    }

    pub async fn action(&self, id: &str, action: &str, ts: i64) -> (u16, Value) {
        request(
            self.addr,
            "POST",
            &format!("{CREATE}/{id}/{action}"),
            "",
            ts,
        )
        .await
    }

    pub fn assert_empty(&self) {
        assert!(self.manager.store().list().unwrap().is_empty());
        assert!(self.lvm.0.lock().unwrap().snapshots.is_empty());
        assert!(self.net.0.lock().unwrap().taps.is_empty());
        assert_eq!(self.fc.count(), 0);
    }
}
