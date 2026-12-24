//! Real host HTTP, SQLite, and Firecracker HTTP/1.1 over UDS. Only the OS is modeled.
mod support;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use cielon_microvm_host::{
    auth::{SIG_HEADER, TS_HEADER},
    firecracker::FirecrackerBackend,
    model::{MachineSize, SandboxState, sandbox_id_for_key},
    network::NetworkManager,
    os::ProcessSignal::{Kill, Term},
    server::MAX_BODY_BYTES,
    storage::StorageManager,
    store::{HostCapacityLimits, ReservationOutcome, ReserveSandboxInput, Store},
};
use serde_json::json;
use support::*;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_concurrent_creates_respect_capacity_and_never_delete_another_tap() {
    check_concurrent_creates(8).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_concurrent_creates_get_twenty_unique_slots() {
    check_concurrent_creates(20).await;
}

async fn check_concurrent_creates(cap: usize) {
    let host = Host::with(|cfg, _, _| {
        cfg.max_running_vms = cap;
        cfg.max_memory_mib = 20 * 4096;
    })
    .await;
    let mut tasks = JoinSet::new();
    let barrier = Arc::new(tokio::sync::Barrier::new(20));
    for i in 0..20 {
        let addr = host.addr;
        let barrier = barrier.clone();
        tasks.spawn(async move {
            barrier.wait().await;
            request(
                addr,
                "POST",
                CREATE,
                &create_body(&format!("key-{i}"), "small"),
                NOW,
            )
            .await
        });
    }
    let mut created = HashSet::new();
    let mut rejected = 0;
    while let Some(result) = tasks.join_next().await {
        let (status, resp) = result.unwrap();
        match status {
            201 => assert!(created.insert(resp["sandboxId"].as_str().unwrap().to_owned())),
            503 => {
                assert_eq!(resp["code"], "capacity_exhausted");
                rejected += 1;
            }
            _ => panic!("{status} {resp}"),
        }
    }
    assert_eq!((created.len(), rejected), (cap, 20 - cap));
    let rows = host.manager.store().list().unwrap();
    assert_eq!(rows.len(), cap);
    assert!(
        rows.iter()
            .all(|r| r.state == SandboxState::Ready && created.contains(&r.id))
    );
    assert_eq!(
        rows.iter().map(|r| r.slot).collect::<HashSet<_>>(),
        (0..cap as u32).collect()
    );
    assert_eq!(host.fc.count(), cap);
    assert_eq!(host.lvm.0.lock().unwrap().snapshots.len(), cap);
    let net = host.net.0.lock().unwrap();
    assert_eq!(net.taps, rows.iter().map(|r| r.tap_name.clone()).collect());
    assert!(net.removed.is_empty());
    assert_eq!(net.scripts, 1);
}

#[tokio::test]
async fn reset_and_resume_cannot_bypass_capacity() {
    let host = Host::with(|cfg, _, _| cfg.max_running_vms = 1).await;
    let first = host.create("first").await;
    host.manager.stop(&first.id).await.unwrap();
    let live = host.create("second").await;
    for action in ["reset", "resume"] {
        assert_eq!(host.action(&first.id, action, NOW).await.0, 503);
        assert_eq!(host.record(&first.id).state, SandboxState::Stopped);
    }
    assert_eq!(host.record(&live.id).pid, live.pid);
    assert_eq!(host.fc.count(), 1);
}

#[tokio::test]
async fn memory_cap_rejects_before_allocating_any_resource() {
    let host = Host::with(|cfg, _, _| cfg.max_memory_mib = 4095).await;
    assert_eq!(
        request(
            host.addr,
            "POST",
            CREATE,
            &create_body("memory", "small"),
            NOW
        )
        .await
        .0,
        503
    );
    host.assert_empty();
    assert!(host.lvm.0.lock().unwrap().calls.is_empty());
    assert_eq!(host.manager.lock_table_len().await, 0);
}

#[tokio::test]
async fn delete_releases_slot_disk_and_mutex() {
    let host = Host::new().await;
    let rec = host.create("delete").await;
    for ts in [NOW, NOW + 1] {
        assert_eq!(
            request(host.addr, "DELETE", &format!("{CREATE}/{}", rec.id), "", ts)
                .await
                .0,
            200
        );
        assert_eq!(host.manager.lock_table_len().await, 0);
        host.assert_empty();
    }
    assert_eq!(host.create("next").await.slot, rec.slot);
}

#[tokio::test]
async fn replay_fails_but_freshly_signed_retry_and_repeated_reads_work() {
    let host = Host::new().await;
    let body = create_body("replay", "small");
    let (a, b) = tokio::join!(
        request(host.addr, "POST", CREATE, &body, NOW),
        request(host.addr, "POST", CREATE, &body, NOW)
    );
    let (success, replay) = if a.0 == 201 { (a, b) } else { (b, a) };
    assert_eq!(success.0, 201);
    assert_eq!(replay.0, 401);
    assert_eq!(replay.1["code"], "replayed_auth_signature");
    assert_eq!(
        request(host.addr, "POST", CREATE, &body, NOW + 1).await.0,
        200
    );
    for _ in 0..2 {
        assert_eq!(request(host.addr, "GET", CREATE, "", NOW).await.0, 200);
    }
    assert_eq!(host.fc.spawns.lock().unwrap().len(), 1);
}

async fn partial_request(host: &Host, headers: &str, prefix: &[u8]) -> String {
    let mut stream = TcpStream::connect(host.addr).await.unwrap();
    let head = format!(
        "POST {CREATE} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{headers}\r\n\r\n"
    );
    stream
        .write_all(&[head.as_bytes(), prefix].concat())
        .await
        .unwrap();
    // Deliberately withhold the remaining bytes until the server responds.
    let mut response = String::new();
    timeout(Duration::from_secs(5), stream.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    response
}

fn auth_headers() -> String {
    format!("{TS_HEADER}: {NOW}\r\n{SIG_HEADER}: {}", "00".repeat(32))
}

#[tokio::test]
async fn unauthenticated_ten_mib_stream_is_rejected_before_upload() {
    let host = Host::new().await;
    for (headers, prefix) in [
        ("Content-Length: 10485760", &b""[..]),
        ("Transfer-Encoding: chunked", &b"a00000\r\nfirst bytes"[..]),
    ] {
        let response = partial_request(&host, headers, prefix).await;
        assert!(
            response.starts_with("HTTP/1.1 401") && response.contains("missing_auth_timestamp"),
            "{response}"
        );
    }
}

#[tokio::test]
async fn bad_timestamp_and_missing_or_malformed_signature_do_not_wait_for_body() {
    let host = Host::new().await;
    for header in [
        format!("{TS_HEADER}: {NOW}"),
        format!("{TS_HEADER}: 0"),
        format!("{TS_HEADER}: {NOW}\r\n{SIG_HEADER}: bad"),
    ] {
        let response =
            partial_request(&host, &format!("{header}\r\nContent-Length: 1024"), b"").await;
        assert!(response.starts_with("HTTP/1.1 401"), "{response}");
    }
}

#[tokio::test]
async fn oversized_declared_body_is_rejected_without_polling() {
    let host = Host::new().await;
    let response = partial_request(
        &host,
        &format!(
            "{}\r\nContent-Length: {}",
            auth_headers(),
            MAX_BODY_BYTES + 1
        ),
        b"",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 413"), "{response}");
}

#[tokio::test]
async fn chunked_stream_stops_at_first_byte_past_limit() {
    let host = Host::new().await;
    let mut prefix = b"100000\r\n".to_vec();
    prefix.resize(prefix.len() + MAX_BODY_BYTES, b'x');
    prefix.extend_from_slice(b"\r\n1\r\ny\r\n");
    let response = partial_request(
        &host,
        &format!("{}\r\nTransfer-Encoding: chunked", auth_headers()),
        &prefix,
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 413"), "{response}");
    assert!(host.manager.replay_cache().is_empty());
}

#[tokio::test]
async fn body_at_limit_reaches_signature_verification() {
    let host = Host::new().await;
    let response = partial_request(
        &host,
        &format!("{}\r\nContent-Length: {MAX_BODY_BYTES}", auth_headers()),
        &vec![b'x'; MAX_BODY_BYTES],
    )
    .await;
    assert!(response.contains("invalid_auth_signature"), "{response}");
    assert!(host.manager.replay_cache().is_empty());
}

#[tokio::test]
async fn stalled_body_times_out() {
    let host = Host::with(|_, _, http| http.body_read = Duration::from_millis(30)).await;
    let response = partial_request(
        &host,
        &format!("{}\r\nContent-Length: 2", auth_headers()),
        b"a",
    )
    .await;
    assert!(response.contains("body_read_timeout"), "{response}");
}

#[tokio::test]
async fn invalid_uplink_is_rejected_before_any_host_command() {
    let net = Arc::new(FakeNetRunner::default());
    let manager = NetworkManager::with_runner("eth0\" drop".into(), true, net.clone());
    assert!(manager.ensure_host_rules().await.is_err());
    assert_eq!(net.0.lock().unwrap().calls, 0);
}

#[tokio::test]
async fn tap_setup_failure_rolls_back_lv_and_tap() {
    let host = Host::new().await;
    host.net.0.lock().unwrap().fail_setup = true;
    let (status, err) = request(host.addr, "POST", CREATE, &create_body("tap", "small"), NOW).await;
    assert_eq!(status, 500);
    assert_eq!(err["code"], "net_cmd_failed");
    host.assert_empty();
}

#[tokio::test]
async fn thin_pool_data_and_metadata_pressure_block_create_before_lvcreate() {
    let host = Host::new().await;
    for (i, (data, metadata)) in [(95., 0.), (0., 95.), (85., 0.), (0., 80.)]
        .into_iter()
        .enumerate()
    {
        {
            let mut pool = host.lvm.0.lock().unwrap();
            pool.data = data;
            pool.metadata = metadata;
        }
        assert_eq!(
            request(
                host.addr,
                "POST",
                CREATE,
                &create_body("pool", "large"),
                NOW + i as i64
            )
            .await
            .0,
            503
        );
        host.assert_empty();
    }
    assert!(host.lvm.0.lock().unwrap().calls.iter().all(|c| c == "lvs"));
}

#[tokio::test]
async fn thin_pool_pressure_leaves_running_vm_unpaused() {
    let host = Host::new().await;
    let rec = host.create("pressure").await;
    host.lvm.0.lock().unwrap().metadata = 95.;
    assert_eq!(host.action(&rec.id, "suspend", NOW).await.0, 503);
    assert_eq!(host.record(&rec.id).state, SandboxState::Ready);
    assert!(
        !host
            .fc
            .api
            .lock()
            .unwrap()
            .calls
            .iter()
            .any(|(r, _)| r == "PATCH /vm")
    );
}

#[tokio::test]
async fn failed_or_malformed_pool_reports_fail_closed() {
    let host = Host::new().await;
    host.lvm.fail("lvs", 5);
    for (i, code) in ["lvm_thinpool_check_failed", "lvm_thinpool_parse_failed"]
        .into_iter()
        .enumerate()
    {
        let (status, resp) = request(
            host.addr,
            "POST",
            CREATE,
            &create_body("bad-lvs", "small"),
            NOW + i as i64,
        )
        .await;
        assert_eq!(status, 500);
        assert_eq!(resp["code"], code);
        host.assert_empty();
        host.lvm.0.lock().unwrap().malformed = true;
    }
}

#[tokio::test]
async fn provisioning_faults_roll_back_newly_created_thin_snapshots() {
    let host = Host::new().await;
    for (i, cmd) in ["lvchange", "lvextend", "resize2fs"]
        .into_iter()
        .enumerate()
    {
        host.lvm.fail(cmd, 5);
        let (status, resp) = request(
            host.addr,
            "POST",
            CREATE,
            &create_body("rollback", "large"),
            NOW + i as i64,
        )
        .await;
        assert_eq!(status, 500);
        assert!(resp["message"].as_str().unwrap().contains(cmd));
        host.assert_empty();
        let pool = host.lvm.0.lock().unwrap();
        assert_eq!(pool.calls.last().unwrap(), "lvremove");
        assert!(pool.active.is_empty());
    }
}

#[tokio::test]
async fn failed_lvremove_on_delete_keeps_record_for_retry() {
    let host = Host::new().await;
    let rec = host.create("delete-fault").await;
    host.lvm.fail("lvremove", 5);
    let err = host.manager.delete(&rec.id).await.unwrap_err();
    assert_eq!(err.body().code, "lvremove_failed");
    assert_eq!(host.record(&rec.id).slot, rec.slot);
    assert_eq!(host.lvm.0.lock().unwrap().snapshots.len(), 1);
    host.manager.delete(&rec.id).await.unwrap();
    host.assert_empty();
}

#[tokio::test]
async fn failed_rollback_does_not_orphan_lv_and_reconcile_can_retry() {
    let host = Host::new().await;
    host.lvm.fail("lvextend", 5);
    host.lvm.fail("lvremove", 5);
    let (status, err) = request(
        host.addr,
        "POST",
        CREATE,
        &create_body("rollback-fault", "large"),
        NOW,
    )
    .await;
    assert_eq!(status, 500);
    assert_eq!(err["code"], "disk_rollback_failed");
    assert_eq!(host.manager.store().list().unwrap().len(), 1);
    host.manager.reconcile_on_boot().await.unwrap();
    host.assert_empty();
}

#[tokio::test]
async fn shrink_checks_actual_thin_usage_and_rejects_unsafe_truncation() {
    let host = Host::new().await;
    let storage = StorageManager::with_runner(host.manager.config(), host.lvm.clone());
    let path = storage
        .provision_disk("disk", MachineSize::Large, false)
        .await
        .unwrap();
    for (used, code) in [(75., "disk_too_small"), (10., "unsafe_disk_shrink")] {
        host.lvm.0.lock().unwrap().used = used;
        let err = storage
            .resize_disk("disk", &path, MachineSize::Large, MachineSize::Small, false)
            .await
            .unwrap_err();
        assert_eq!(err.body().code, code);
    }
    host.lvm.fail("lvs", 5);
    let err = storage
        .resize_disk("disk", &path, MachineSize::Large, MachineSize::Small, false)
        .await
        .unwrap_err();
    assert_eq!(err.body().code, "storage_cmd_failed");
    assert_eq!(host.lvm.0.lock().unwrap().snapshots["vg/sbx-disk"], 112);
}

#[tokio::test]
async fn disk_growth_propagates_fs_errors_and_accepts_corrected_fs() {
    let host = Host::new().await;
    let storage = StorageManager::with_runner(host.manager.config(), host.lvm.clone());
    for (cmd, status, code) in [
        ("e2fsck", 4, "e2fsck_failed"),
        ("resize2fs", 1, "storage_cmd_failed"),
        ("e2fsck", 1, ""),
    ] {
        let path = storage
            .provision_disk("disk", MachineSize::Small, false)
            .await
            .unwrap();
        host.lvm.fail(cmd, status);
        let result = storage
            .resize_disk("disk", &path, MachineSize::Small, MachineSize::Large, false)
            .await;
        if code.is_empty() {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().body().code, code);
        }
        storage.delete_disk("disk", &path).await.unwrap();
    }
}

#[tokio::test]
async fn mmds_wipe_failure_preserves_sqlite_secret_until_success() {
    let host = Host::new().await;
    let rec = host.create("wipe").await;
    let pid = rec.pid.unwrap();
    host.fc.api.lock().unwrap().fail = Some("PUT /mmds");
    let (status, err) = host.action(&rec.id, "clear-bootstrap", NOW).await;
    assert_eq!(status, 500);
    assert_eq!(err["code"], "firecracker_api_error");
    assert_eq!(host.record(&rec.id).env_file_b64, rec.env_file_b64);
    assert_eq!(
        host.fc.api.lock().unwrap().mmds[&pid]["latest"]["meta-data"]["cielon-session-env"],
        rec.env_file_b64.unwrap()
    );
    host.fc.api.lock().unwrap().fail = None;
    assert_eq!(
        host.action(&rec.id, "clear-bootstrap", NOW + 1).await.0,
        200
    );
    assert!(host.record(&rec.id).env_file_b64.is_none());
    assert_eq!(
        host.fc.api.lock().unwrap().mmds[&pid],
        json!({"latest":{"meta-data":{}}})
    );
}

#[tokio::test]
async fn mmds_startup_failure_rolls_back_process_tap_and_disk() {
    let host = Host::new().await;
    host.fc.api.lock().unwrap().fail = Some("PUT /mmds");
    let (status, err) = request(
        host.addr,
        "POST",
        CREATE,
        &create_body("start-failure", "small"),
        NOW,
    )
    .await;
    assert_eq!(status, 500);
    assert_eq!(err["code"], "firecracker_api_error");
    host.assert_empty();
}

#[tokio::test]
async fn hung_firecracker_socket_times_out_and_rolls_back() {
    let host = Host::with(|_, fc, _| fc.api_request = Duration::from_millis(40)).await;
    host.fc.api.lock().unwrap().hang = Some("PUT /machine-config");
    let (status, err) = timeout(
        Duration::from_secs(5),
        request(
            host.addr,
            "POST",
            CREATE,
            &create_body("hang", "small"),
            NOW,
        ),
    )
    .await
    .unwrap();
    assert_eq!(status, 500);
    assert_eq!(err["code"], "firecracker_api_timeout");
    host.assert_empty();
}

#[tokio::test]
async fn http_deadline_does_not_cancel_resource_cleanup() {
    let host = Host::with(|_, fc, http| {
        fc.api_request = Duration::from_millis(150);
        http.request_handle = Duration::from_millis(20);
    })
    .await;
    host.fc.api.lock().unwrap().hang = Some("PUT /machine-config");
    let (status, err) = request(
        host.addr,
        "POST",
        CREATE,
        &create_body("deadline", "small"),
        NOW,
    )
    .await;
    assert_eq!(status, 504);
    assert_eq!(err["code"], "request_timeout");
    timeout(Duration::from_secs(5), async {
        while host.fc.spawns.lock().unwrap().is_empty()
            || !host.manager.store().list().unwrap().is_empty()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    host.assert_empty();
}

#[tokio::test]
async fn real_uds_cold_boot_snapshot_and_restore_sequence() {
    let host = Host::new().await;
    let rec = host.create("snap").await;
    assert_eq!(host.action(&rec.id, "suspend", NOW).await.0, 200);
    assert!(host.record(&rec.id).has_snapshot);
    assert_eq!(host.fc.count(), 0);
    assert_eq!(host.action(&rec.id, "resume", NOW).await.0, 200);
    assert_ne!(host.record(&rec.id).pid, rec.pid);
    let api = host.fc.api.lock().unwrap();
    assert_eq!(
        api.calls
            .iter()
            .map(|(r, _)| r.as_str())
            .collect::<Vec<_>>(),
        [
            "PUT /machine-config",
            "PUT /boot-source",
            "PUT /drives/rootfs",
            "PUT /network-interfaces/eth0",
            "PUT /mmds/config",
            "PUT /mmds",
            "PUT /actions",
            "PATCH /vm",
            "PUT /snapshot/create",
            "PUT /snapshot/load"
        ]
    );
}

#[tokio::test]
async fn failed_snapshot_load_is_reaped_before_cold_fallback() {
    let host = Host::new().await;
    let rec = host.create("bad-snap").await;
    host.manager.suspend(&rec.id).await.unwrap();
    host.fc.api.lock().unwrap().fail = Some("PUT /snapshot/load");
    host.manager
        .resume(&rec.id, Default::default())
        .await
        .unwrap();
    assert_eq!(host.fc.spawns.lock().unwrap().len(), 3);
    assert_eq!(host.fc.count(), 1);
    assert!(!host.record(&rec.id).has_snapshot);
}

#[tokio::test]
async fn unexpected_exit_updates_sqlite_and_closes_billing_without_get() {
    let host = Host::new().await;
    for (code, expected) in [(137, SandboxState::Error), (0, SandboxState::Stopped)] {
        let rec = host.create(&format!("exit-{code}")).await;
        host.fc.exit(rec.pid.unwrap(), code);
        timeout(Duration::from_secs(5), async {
            while host.record(&rec.id).state == SandboxState::Ready {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let row = host.record(&rec.id);
        assert_eq!(row.state, expected);
        assert_eq!(row.pid, None);
        assert!(row.pid_identity.is_none());
        assert_eq!(
            host.manager.store().run_intervals(&rec.id).unwrap()[0].stopped_at_ms,
            Some(NOW)
        );
    }
}

#[tokio::test]
async fn recycled_pid_on_boot_closes_interval_and_is_never_signaled() {
    let host = Host::new().await;
    let rec = host.create("old").await;
    host.fc.recycle(rec.pid.unwrap());
    host.manager.reconcile_on_boot().await.unwrap();
    assert_eq!(host.record(&rec.id).state, SandboxState::Stopped);
    assert!(
        host.manager.store().run_intervals(&rec.id).unwrap()[0]
            .stopped_at_ms
            .is_some()
    );
    host.manager.delete(&rec.id).await.unwrap();
    assert!(host.fc.signals.lock().unwrap().is_empty());
}

#[tokio::test]
async fn recycled_pid_before_stop_receives_no_signal() {
    let host = Host::new().await;
    let rec = host.create("recycle").await;
    host.fc.recycle(rec.pid.unwrap());
    host.manager.stop(&rec.id).await.unwrap();
    assert!(host.fc.signals.lock().unwrap().is_empty());
}

#[tokio::test]
async fn recycled_pid_after_sigterm_is_never_killed() {
    let host = Host::new().await;
    let rec = host.create("race").await;
    *host.fc.recycle_on_term.lock().unwrap() = true;
    host.manager.stop(&rec.id).await.unwrap();
    assert_eq!(*host.fc.signals.lock().unwrap(), [(rec.pid.unwrap(), Term)]);
}

#[tokio::test]
async fn unresponsive_verified_child_is_killed_after_term() {
    let host = Host::new().await;
    let rec = host.create("stubborn").await;
    *host.fc.ignore_term.lock().unwrap() = true;
    host.manager.stop(&rec.id).await.unwrap();
    let pid = rec.pid.unwrap();
    assert_eq!(*host.fc.signals.lock().unwrap(), [(pid, Term), (pid, Kill)]);
    assert_eq!(host.fc.count(), 0);
}

const LIMITS: HostCapacityLimits = HostCapacityLimits {
    max_running_vms: 1,
    max_vcpus: 4,
    max_memory_mib: 8192,
};

#[tokio::test]
async fn boot_recovers_crashed_initial_reservation_and_reuses_slot() {
    let host = Host::new().await;
    let cfg = host.manager.config();
    let storage = StorageManager::with_runner(cfg, host.lvm.clone());
    let network = NetworkManager::with_runner(cfg.uplink_iface.clone(), true, host.net.clone());
    let id = sandbox_id_for_key("crashed");
    // Commit the reservation through an independent SQLite connection, as on restart.
    let store = Store::open(&cfg.db_path()).unwrap();
    let reservation = store
        .reserve_provisioning(
            ReserveSandboxInput {
                id: id.clone(),
                idempotency_key: "crashed".into(),
                machine: MachineSize::Small,
                rootfs_path: storage.rootfs_path_for(&id),
                snapshot_dir: cfg.snapshots_dir().join(&id).display().to_string(),
                env_file_b64: "secret".into(),
                now_ms: NOW,
            },
            LIMITS,
        )
        .unwrap();
    let ReservationOutcome::Reserved(rec) = reservation else {
        panic!()
    };
    storage
        .provision_disk(&id, rec.machine, false)
        .await
        .unwrap();
    network.ensure_tap(&rec.network()).await.unwrap();
    drop(store);
    host.manager.init_host().await.unwrap();
    host.assert_empty();
    assert_eq!(host.create("after-crash").await.slot, rec.slot);
}

#[tokio::test]
async fn boot_preserves_disk_after_interrupted_reset() {
    let host = Host::new().await;
    let rec = host.create("reset").await;
    host.manager
        .store()
        .reserve_existing_for_start(&rec.id, rec.machine, LIMITS, NOW)
        .unwrap();
    host.manager.reconcile_on_boot().await.unwrap();
    assert_eq!(host.record(&rec.id).state, SandboxState::Error);
    assert_eq!(host.lvm.0.lock().unwrap().snapshots.len(), 1);
    assert_eq!(host.fc.count(), 0);
}

#[test]
fn jailer_layout_rejects_unsafe_host_paths_and_ids() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = config(&tmp);
    cfg.jailer_bin = Some("/usr/bin/jailer".into());
    assert!(
        FirecrackerBackend::from_config(&cfg)
            .jailer_layout("../escape")
            .is_err()
    );
    for bin in ["relative", "/opt/../firecracker"] {
        cfg.firecracker_bin = bin.into();
        assert!(
            FirecrackerBackend::from_config(&cfg)
                .jailer_layout("mvm-safe")
                .is_err()
        );
    }
}

#[tokio::test]
async fn jailer_stages_persistent_disk_and_snapshot_paths_inside_chroot() {
    let host = Host::with(|cfg, _, _| {
        cfg.jailer_bin = Some("/usr/bin/jailer".into());
        cfg.storage_mode = cielon_microvm_host::config::StorageMode::FileCopy;
        // SAFETY: these POSIX calls only read the test process's effective credentials.
        (cfg.jailer_uid, cfg.jailer_gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        std::fs::write(&cfg.base_rootfs_path, b"rootfs").unwrap();
    })
    .await;
    let rec = host.create("jail").await;
    let layout = FirecrackerBackend::from_config(host.manager.config())
        .jailer_layout(&rec.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        host.fc.spawns.lock().unwrap()[0].socket_path,
        layout.host_socket_path
    );
    assert_eq!(
        std::fs::read(&layout.host_kernel_staged).unwrap(),
        b"kernel"
    );
    std::fs::write(&layout.host_rootfs_staged, b"guest writes").unwrap();
    host.manager.suspend(&rec.id).await.unwrap();
    assert!(!layout.sandbox_jail_dir.exists());
    assert_eq!(std::fs::read(&rec.rootfs_path).unwrap(), b"guest writes");
    host.manager
        .resume(&rec.id, Default::default())
        .await
        .unwrap();
    let api = host.fc.api.lock().unwrap();
    assert_eq!(api.calls[1].1["kernel_image_path"], "/vmlinux");
    assert_eq!(api.calls[2].1["path_on_host"], "/rootfs.ext4");
    assert_eq!(api.calls.last().unwrap().0, "PUT /snapshot/load");
    assert_eq!(
        api.calls.last().unwrap().1["snapshot_path"],
        "/snapshots/vmstate"
    );
}

#[tokio::test]
async fn new_reservation_never_preemptively_deletes_an_existing_tap() {
    let host = Host::new().await;
    host.net.0.lock().unwrap().taps.insert("fc0".to_owned());
    let (status, err) = request(
        host.addr,
        "POST",
        CREATE,
        &create_body("occupied", "small"),
        NOW,
    )
    .await;
    assert_eq!(status, 500);
    assert_eq!(err["code"], "net_cmd_failed");
    assert!(host.manager.store().list().unwrap().is_empty());
    assert!(host.lvm.0.lock().unwrap().snapshots.is_empty());
    let net = host.net.0.lock().unwrap();
    assert!(net.taps.contains("fc0"));
    assert!(net.removed.is_empty());
}

#[tokio::test]
async fn resize_retry_after_filesystem_error_does_not_extend_twice_or_bill_downtime() {
    let host = Host::new().await;
    let rec = host.create("growth").await;
    host.lvm.fail("resize2fs", 1);
    let path = format!("{CREATE}/{}/resume", rec.id);
    let body = r#"{"machine":"large"}"#;
    assert_eq!(request(host.addr, "POST", &path, body, NOW).await.0, 500);
    let row = host.record(&rec.id);
    assert_eq!(row.machine, MachineSize::Small);
    assert_eq!(row.state, SandboxState::Stopped);
    assert!(row.pid.is_none());
    assert_eq!(
        host.manager.store().run_intervals(&rec.id).unwrap()[0].stopped_at_ms,
        Some(NOW)
    );
    assert_eq!(
        request(host.addr, "POST", &path, body, NOW + 1).await.0,
        200
    );
    assert_eq!(host.record(&rec.id).machine, MachineSize::Large);
    assert_eq!(
        host.lvm
            .0
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| *c == "lvextend")
            .count(),
        1
    );
}

#[tokio::test]
async fn stale_reaper_cannot_close_new_generation_with_same_pid() {
    let host = Host::new().await;
    let rec = host.create("stale-exit").await;
    let store = host.manager.store();
    assert!(
        !store
            .mark_exited_if_pid_matches(
                &rec.id,
                rec.pid.unwrap(),
                Some("older"),
                Some("stale exit"),
                NOW
            )
            .unwrap()
    );
    assert_eq!(host.record(&rec.id).state, SandboxState::Ready);
    assert_eq!(store.run_intervals(&rec.id).unwrap()[0].stopped_at_ms, None);
}

#[tokio::test]
async fn stopped_vm_cannot_report_successful_mmds_wipe() {
    let host = Host::new().await;
    let rec = host.create("stopped-wipe").await;
    host.manager.suspend(&rec.id).await.unwrap();
    assert_eq!(host.action(&rec.id, "clear-bootstrap", NOW).await.0, 409);
    assert_eq!(host.record(&rec.id).env_file_b64, rec.env_file_b64);
}

#[tokio::test]
async fn stalled_header_prefix_does_not_hold_connection_open() {
    let host = Host::with(|_, _, http| http.header_read = Duration::from_millis(50)).await;
    let mut stream = TcpStream::connect(host.addr).await.unwrap();
    stream.write_all(b"P").await.unwrap();
    let mut buf = [0u8; 1];
    let result = timeout(Duration::from_secs(5), stream.read(&mut buf))
        .await
        .unwrap();
    assert!(matches!(result, Ok(0) | Err(_)));
}
