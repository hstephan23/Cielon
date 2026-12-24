use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use base64::Engine;
use bytes::Bytes;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;

use cielon_microvm_host::auth::{SIG_HEADER, TS_HEADER, sign_request};
use cielon_microvm_host::config::HostConfig;
use cielon_microvm_host::firecracker::MockBackend;
use cielon_microvm_host::manager::SandboxManager;
use cielon_microvm_host::server::spawn_test_server;

const TEST_SECRET: &str = "super-secret-microvm-key";

fn sample_env_b64() -> String {
    let raw = "\
ZERON_RUNNER_ENROLL=org_1.user_1.cloud-1.secretcode123\n\
CIELON_EDGE_URL=https://edge.example.com\n\
ZERON_DEVICE_NAME=\"Cloud session\"\n\
ZERON_DEVICE_PLATFORM=cloud\n\
ZERON_CLOUD_ACCOUNT=cloud-acct\n\
ZERON_CLOUD_CHAT=chat-1\n\
ZERON_CLOUD_REPO=https://github.com/acme/app.git\n\
ZERON_CLOUD_PATH=/home/user/app\n\
ZERON_CLOUD_BRANCH=main\n\
ZERON_AUTO_UPDATE=1\n\
HOME=/home/user\n";
    base64::engine::general_purpose::STANDARD.encode(raw)
}

async fn send_http(
    addr: std::net::SocketAddr,
    method: Method,
    path_and_query: &str,
    body: Option<Value>,
    auth_ts: Option<i64>,
) -> (StatusCode, Value) {
    let stream = TcpStream::connect(addr).await.expect("connect test server");
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .expect("http1 handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let bytes = body
        .map(|v| serde_json::to_vec(&v).unwrap())
        .unwrap_or_default();
    let mut builder = Request::builder()
        .method(method.clone())
        .uri(path_and_query)
        .header("host", addr.to_string())
        .header("accept", "application/json");
    if !bytes.is_empty() {
        builder = builder.header("content-type", "application/json");
    }
    if let Some(ts) = auth_ts {
        let sig = sign_request(TEST_SECRET, ts, method.as_str(), path_and_query, &bytes);
        builder = builder
            .header(TS_HEADER, ts.to_string())
            .header(SIG_HEADER, sig);
    }
    let req = builder.body(Full::new(Bytes::from(bytes))).unwrap();
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let raw = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&raw)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw) }));
    (status, json)
}

#[tokio::test]
async fn full_microvm_http_lifecycle_suspend_resume_resize_and_metering() {
    let tmp = TempDir::new().unwrap();
    let clock = Arc::new(AtomicI64::new(1_700_000_000_000));
    let clock_clone = Arc::clone(&clock);
    let now_fn = Arc::new(move || clock_clone.load(Ordering::SeqCst));

    let mut cfg = HostConfig::for_test(tmp.path().to_path_buf(), TEST_SECRET);
    cfg.max_vcpus = 10;
    cfg.max_memory_mib = 20_480;

    let backend = Arc::new(MockBackend::new());
    let manager = Arc::new(
        SandboxManager::with_backend(cfg, backend.clone(), now_fn).expect("create manager"),
    );
    manager.init_host().await.unwrap();
    let (addr, handle) = spawn_test_server(Arc::clone(&manager)).await.unwrap();

    // 1. /healthz works without auth; /v1/* rejects without auth.
    let (status, health) = send_http(addr, Method::GET, "/healthz", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(health["ok"], true);

    let (status, err) = send_http(addr, Method::GET, "/v1/sandboxes", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(err["code"], "missing_auth_timestamp");

    // 2. Create sandbox (default: 4 vCPU, 8192 MiB) & verify idempotency.
    let t0 = clock.load(Ordering::SeqCst);
    let create_body = json!({
        "idempotencyKey": "cloud-session-1-g1",
        "machine": "default",
        "envFileB64": sample_env_b64()
    });
    let (status, created) = send_http(
        addr,
        Method::POST,
        "/v1/sandboxes",
        Some(create_body.clone()),
        Some(t0),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let sandbox_id = created["sandboxId"].as_str().unwrap().to_string();
    assert!(sandbox_id.starts_with("mvm-"));
    assert_eq!(created["state"], "ready");

    let (status, replay) = send_http(
        addr,
        Method::POST,
        "/v1/sandboxes",
        Some(create_body),
        Some(t0 + 1),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["sandboxId"], sandbox_id);

    // 3. Clear bootstrap wipes MMDS secrets.
    assert!(
        backend
            .vms
            .lock()
            .await
            .get(&sandbox_id)
            .unwrap()
            .mmds_env
            .is_some()
    );
    let (status, cleared) = send_http(
        addr,
        Method::POST,
        &format!("/v1/sandboxes/{sandbox_id}/clear-bootstrap"),
        None,
        Some(t0 + 1_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["cleared"], true);
    assert!(
        backend
            .vms
            .lock()
            .await
            .get(&sandbox_id)
            .unwrap()
            .mmds_env
            .is_none()
    );

    // 4. Advance 60s and suspend to RAM snapshot.
    clock.store(t0 + 60_000, Ordering::SeqCst);
    let (status, suspended) = send_http(
        addr,
        Method::POST,
        &format!("/v1/sandboxes/{sandbox_id}/suspend"),
        None,
        Some(t0 + 60_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(suspended["state"], "stopped");
    assert_eq!(suspended["stoppedAt"], t0 + 60_000);

    let (status, info) = send_http(
        addr,
        Method::GET,
        &format!("/v1/sandboxes/{sandbox_id}"),
        None,
        Some(t0 + 60_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["hasSnapshot"], true);

    // 5. Stay asleep 120s, then resume (same machine -> fast snapshot load!).
    clock.store(t0 + 180_000, Ordering::SeqCst);
    let (status, resumed) = send_http(
        addr,
        Method::POST,
        &format!("/v1/sandboxes/{sandbox_id}/resume"),
        Some(json!({})),
        Some(t0 + 180_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resumed["state"], "ready");
    {
        let vms = backend.vms.lock().await;
        let vm = vms.get(&sandbox_id).unwrap();
        assert_eq!(vm.resume_from_snapshot_count, 1);
        assert_eq!(vm.cold_start_count, 1);
    }

    // 6. Run for 30s on default, then stop and resize to large (8 vCPU -> 2x multiplier).
    clock.store(t0 + 210_000, Ordering::SeqCst);
    let (status, _) = send_http(
        addr,
        Method::POST,
        &format!("/v1/sandboxes/{sandbox_id}/stop"),
        None,
        Some(t0 + 210_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    clock.store(t0 + 220_000, Ordering::SeqCst);
    let (status, _) = send_http(
        addr,
        Method::POST,
        &format!("/v1/sandboxes/{sandbox_id}/resume"),
        Some(json!({ "machine": "large" })),
        Some(t0 + 220_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    {
        let vms = backend.vms.lock().await;
        assert_eq!(vms.get(&sandbox_id).unwrap().cold_start_count, 2);
    }

    // 7. Capacity guard: 8 vCPU used out of 10 max -> creating another 4-vCPU default fails 503.
    let (status, cap_err) = send_http(
        addr,
        Method::POST,
        "/v1/sandboxes",
        Some(json!({
            "idempotencyKey": "cloud-session-2-g1",
            "machine": "default",
            "envFileB64": sample_env_b64()
        })),
        Some(t0 + 220_000),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(cap_err["code"], "capacity_exhausted");
    assert_eq!(cap_err["retryable"], true);

    // 8. Advance 30s on large (30s * 2x = 60 billed s). Total billed = 60*1 + 30*1 + 30*2 = 150s.
    clock.store(t0 + 250_000, Ordering::SeqCst);
    let (status, usage) = send_http(
        addr,
        Method::GET,
        &format!(
            "/v1/sandboxes/{sandbox_id}/usage?since={t0}&until={}",
            t0 + 250_000
        ),
        None,
        Some(t0 + 250_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(usage["seconds"], 150);
    assert_eq!(usage["machine"], "large");
    assert_eq!(usage["running"], true);

    // 9. List & host status.
    let (status, listed) =
        send_http(addr, Method::GET, "/v1/sandboxes", None, Some(t0 + 250_000)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["sandboxes"].as_array().unwrap().len(), 1);

    let (status, host) = send_http(addr, Method::GET, "/v1/host", None, Some(t0 + 250_000)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(host["runningVms"], 1);
    assert_eq!(host["allocatedVcpus"], 8);

    // 10. Hard reset works cleanly.
    let (status, _) = send_http(
        addr,
        Method::POST,
        &format!("/v1/sandboxes/{sandbox_id}/reset"),
        None,
        Some(t0 + 250_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // 11. Delete removes sandbox cleanly.
    let (status, deleted) = send_http(
        addr,
        Method::DELETE,
        &format!("/v1/sandboxes/{sandbox_id}"),
        None,
        Some(t0 + 250_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["deleted"], true);

    let (status, _) = send_http(
        addr,
        Method::GET,
        &format!("/v1/sandboxes/{sandbox_id}"),
        None,
        Some(t0 + 250_000),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    handle.abort();
}
