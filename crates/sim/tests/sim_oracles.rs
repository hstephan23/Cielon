//! Replay with SIM_SEED=7 SIM_SCENARIO=oracle_crdt_and_relay_convergence
//! cargo test -p cielon-sim --test sim_oracles
use chrono::DateTime;
use cielon_doc::{
    CommandDisposition, EvaluationContext, MessagePart, MessageStatus, RowOp, SegmentWriter,
    SessionCommandEntry, SessionCommandPayload as Payload, SessionCommandStatus as Status,
    SessionDoc, evaluate_command,
};
use cielon_proto::{Chat, Space, voice::remote};
use cielon_sim::{
    clock::EPOCH_MS,
    edge::{RETENTION_MS, SimDeviceLink},
    network::{CHAT, Fault, REGISTRY, SimNetwork},
    rng::SimEntropy,
    world::{DOC, SimWorld},
};
use cielon_sync::{
    DocsStore, Entropy, StoreFault, SyncError,
    chat_client::ChatTransport,
    chat_frames::{ErrorHeader, StateHeader},
};
use futures::FutureExt;
use loro::{ExportMode, LoroDoc};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    panic::AssertUnwindSafe,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::time::{Duration, Instant, sleep, timeout};

async fn seeds<F: Future<Output = ()>>(name: &str, scenario: impl Fn(u64) -> F) {
    if std::env::var("SIM_SCENARIO").is_ok_and(|v| v != name) {
        return;
    }
    let one = std::env::var("SIM_SEED")
        .ok()
        .map(|s| s.parse::<u64>().expect("SIM_SEED"));
    let count = one.map_or_else(
        || std::env::var("SIM_SEEDS").map_or(32, |n| n.parse().expect("SIM_SEEDS")),
        |_| 1,
    );
    assert!(count > 0);
    for i in 0..count {
        let seed = one.unwrap_or(i);
        let result = AssertUnwindSafe(timeout(Duration::from_secs(180), scenario(seed)))
            .catch_unwind()
            .await;
        if !matches!(result, Ok(Ok(()))) {
            panic!(
                "SIM_SEED={seed} SIM_SCENARIO={name} cargo test -p cielon-sim --test sim_oracles -- --nocapture ({result:?})"
            );
        }
    }
}

macro_rules! oracle {
    ($name:ident, |$seed:ident| $body:block) => {
        #[tokio::test(flavor = "current_thread", start_paused = true)]
        async fn $name() {
            seeds(stringify!($name), |$seed| async move $body).await;
        }
    };
}

async fn settle(ms: u64) {
    sleep(Duration::from_millis(ms)).await;
}

async fn until(label: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..400 {
        if check() {
            return;
        }
        settle(25).await;
    }
    panic!("did not converge: {label}");
}

fn check_chat(world: &SimWorld, expected: &BTreeMap<String, String>) {
    let base = &world.node(0).session;
    let vv = base.doc().oplog_vv();
    let entries = serde_json::to_vec(&base.read_entries().unwrap()).unwrap();
    for node in world.online() {
        assert_eq!(node.session.doc().oplog_vv(), vv);
        let actual = node.session.read_entries().unwrap();
        assert!(
            serde_json::to_vec(&actual).unwrap() == entries,
            "different ordered entries on {}",
            node.id
        );
        assert_eq!(actual.len(), expected.len());
        let mut seen = expected.clone();
        for entry in actual {
            assert_eq!(entry.status, Some(MessageStatus::Complete));
            let [MessagePart::Text { text, .. }] = &entry.parts[..] else {
                panic!("invalid text")
            };
            assert!(
                seen.remove(&entry.id).as_ref() == Some(text),
                "lost or duplicated {}",
                entry.id
            );
        }
        assert!(seen.is_empty());
        assert_eq!(node.chat.stats().pending_pushes, 0);
        assert!(!node.store.has_pending_chat_updates(DOC).unwrap());
    }
}

oracle!(oracle_crdt_and_relay_convergence, |seed| {
    let mut world = SimWorld::new(seed).await;
    let rng = SimEntropy::new(seed);
    let net = world.net.clone();
    settle(80).await;
    net.partition("node-1", CHAT);
    net.inject(CHAT, "node-0", Fault::DropAck);
    net.inject(CHAT, "node-1", Fault::Reorder);
    net.inject(CHAT, "node-2", Fault::Drop);
    net.inject(CHAT, "node-2", Fault::Duplicate);
    let mut expected = BTreeMap::new();
    for n in world.online() {
        let text = rng.uuid_v4();
        expected.insert(n.id.clone(), text.clone());
        n.message(&n.id, &text);
    }
    let desktop = world.node(2);
    let doc = &desktop.session;
    let mut since = doc.doc().oplog_vv();
    let at = desktop.env.wall_ms();
    let mut writer = SegmentWriter::begin(doc, "reply", &desktop.id, at).unwrap();
    for text in ["one", "one two"] {
        writer
            .sync(&[MessagePart::Text {
                id: "t".into(),
                text: text.into(),
            }])
            .unwrap();
        desktop.publish_since(&since);
        since = doc.doc().oplog_vv();
    }
    writer
        .finish_at(
            &[MessagePart::Text {
                id: "t".into(),
                text: "one two three".into(),
            }],
            MessageStatus::Complete,
            at + 17,
        )
        .unwrap();
    desktop.publish_since(&since);
    expected.insert("reply".into(), "one two three".into());
    settle(180).await;
    assert!(net.counts("node-1", CHAT).1 > 0);
    assert!(world.node(1).store.has_pending_chat_updates(DOC).unwrap());
    assert!(world.node(0).store.has_pending_chat_updates(DOC).unwrap());
    world.kill_node(1);
    net.edge.chat.lock().unwrap().evict();
    net.heal_all();
    world.reboot_node(1).await;
    until("durable replay", || {
        world.online().all(|n| {
            n.chat.stats().connected
                && n.chat.stats().pending_pushes == 0
                && n.session.read_entries().unwrap().len() == 4
        })
    })
    .await;
    settle(100).await;
    check_chat(&world, &expected);
    {
        let room = net.edge.chat.lock().unwrap();
        assert_eq!(room.head_seq, 6);
        assert!(room.duplicates > 0);
    }
    // The queue must outlive all sockets, including the sender.
    net.partition(CHAT, "node-0");
    world.node(2).chat.set_queue_pushes(true);
    world.node(2).message("queued", "offline host");
    expected.insert("queued".into(), "offline host".into());
    settle(120).await;
    assert_eq!(net.edge.chat.lock().unwrap().queue_len(), 1);
    net.edge.chat.lock().unwrap().evict();
    net.heal_all();
    until("queue receipt", || {
        net.edge.chat.lock().unwrap().queue_len() == 0
            && world
                .online()
                .all(|n| n.chat.stats().connected && n.session.read_entries().unwrap().len() == 5)
    })
    .await;
    check_chat(&world, &expected);

    // Relay-only history forces a real multi-fragment export. Cut at 64 KiB
    // inside the first 512 KiB window. No room row can repair this loss.
    let blob: Vec<u8> = (0..9000).flat_map(|_| rng.u64().to_le_bytes()).collect();
    let host = world.node(0);
    host.session
        .doc()
        .get_map("attachments")
        .insert("blob", blob.as_slice())
        .unwrap();
    host.session
        .write_user_message("history", &host.id, "attached", host.env.wall_ms())
        .unwrap();
    expected.insert("history".into(), "attached".into());
    net.cut_transfer("node-1");
    world.node(1).relay.ask_host();
    until("partial window", || net.interrupted("node-1") == 1).await;
    assert_eq!(world.node(1).session.read_entries().unwrap().len(), 5);
    world.node(2).relay.ask_host();
    until("relay repair", || {
        world.online().all(|n| {
            n.chat.stats().connected
                && n.session.doc().oplog_vv() == world.node(0).session.doc().oplog_vv()
        })
    })
    .await;
    check_chat(&world, &expected);
    let snapshot = host.session.export_snapshot().unwrap();
    let frontier = host.session.doc().oplog_vv().encode();
    {
        let mut room = net.edge.chat.lock().unwrap();
        let seq = room.head_seq;
        assert!(room.checkpoint(seq, snapshot.clone(), frontier.clone()));
        let part = room.range(Some(17), None);
        assert_eq!(part.status, 206);
        assert!(part.bytes == snapshot[17..]);
        assert!(room.checkpoint(seq, snapshot, frontier));
        assert_eq!(room.range(Some(17), Some(&part.etag)).status, 200);
        assert_eq!(room.range(Some(17), None).status, 200);
        let etag = room.range(None, None).etag;
        assert_eq!(room.range(Some(usize::MAX), Some(&etag)).status, 416);
        room.evict();
    }
    world.reboot_node(2).await;
    check_chat(&world, &expected);
});

fn issue(world: &SimWorld, i: usize, id: &str, at: i64, payload: Payload) {
    let node = world.node(i);
    let since = node.session.doc().oplog_vv();
    node.session
        .queue_command(&SessionCommandEntry {
            id: id.into(),
            issued_by: node.id.clone(),
            issued_at: at,
            status: Status::Pending,
            payload,
            based_on: None,
            expires_at: None,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        })
        .unwrap();
    node.publish_since(&since);
}

// Crash between recording a disposition and publishing the status. On
// replay the durable ledger must suffice to finish that publication.
fn dispatch(world: &SimWorld, limit: usize, log: &mut Vec<(String, Status)>) {
    let host = world.node(0);
    let entries = host.session.read_commands().unwrap();
    let cx = EvaluationContext {
        is_processed: &|id| host.store.is_processed(id).unwrap(),
        now_ms: host.env.wall_ms(),
        entries: &entries,
        current_turn_id: None,
        turn_is_past: &|_| false,
    };
    let mut count = 0;
    for entry in &entries {
        let status = match evaluate_command(entry, &cx) {
            CommandDisposition::Skip => {
                let (outcome, _) = host
                    .store
                    .processed_outcome(&entry.id)
                    .unwrap()
                    .unwrap()
                    .unwrap();
                serde_json::from_str(&outcome).unwrap()
            }
            decision => {
                let status = match decision {
                    CommandDisposition::Execute => Status::Applied,
                    CommandDisposition::Superseded => Status::Superseded,
                    _ => panic!("unexpected disposition {decision:?}"),
                };
                assert!(host.store.mark_processed(&entry.id).unwrap());
                host.store
                    .record_processed_outcome(
                        &entry.id,
                        &serde_json::to_string(&status).unwrap(),
                        None,
                    )
                    .unwrap();
                log.push((entry.id.clone(), status));
                count += 1;
                if count == limit {
                    return;
                }
                status
            }
        };
        if entry.status != status {
            let since = host.session.doc().oplog_vv();
            host.session
                .set_command_status(&entry.id, status, None)
                .unwrap();
            host.publish_since(&since);
        }
    }
}

oracle!(oracle_command_ledger_linearizability, |seed| {
    let mut world = SimWorld::new(seed).await;
    let tie = world.node(2).env.wall_ms();
    issue(
        &world,
        0,
        "run",
        world.node(0).env.wall_ms(),
        Payload::Run {
            request: serde_json::from_value(
                json!({"prompt":"run","cwd":"/","sandbox":"read-only"}),
            )
            .unwrap(),
            message_id: "first".into(),
        },
    );
    issue(
        &world,
        1,
        "steer",
        world.node(1).env.wall_ms(),
        Payload::Steer {
            prompt: "next".into(),
            message_id: None,
        },
    );
    issue(&world, 1, "tie-a", tie, Payload::Interrupt {});
    issue(&world, 2, "tie-z", tie, Payload::Interrupt {});
    until("concurrent commands", || {
        world.online().all(|n| {
            n.session.read_commands().unwrap().len() == 4 && n.chat.stats().pending_pushes == 0
        })
    })
    .await;
    let ordered = world.node(0).session.read_commands().unwrap();
    for node in world.online() {
        assert_eq!(node.session.read_commands().unwrap(), ordered);
    }
    let mut expected: Vec<_> = ordered
        .iter()
        .map(|entry| {
            (
                entry.id.clone(),
                if entry.id == "tie-a" {
                    Status::Superseded
                } else {
                    Status::Applied
                },
            )
        })
        .collect();
    let mut log = vec![];
    world.node(0).snapshot();
    dispatch(&world, 1 + (seed % 4) as usize, &mut log);
    world.kill_node(0);
    world.reboot_node(0).await;
    dispatch(&world, usize::MAX, &mut log);
    assert_eq!(log, expected);
    until("applied interrupt", || {
        world.online().all(|n| {
            n.session
                .read_commands()
                .unwrap()
                .iter()
                .all(|c| c.status != Status::Pending)
        })
    })
    .await;
    issue(&world, 1, "late", tie - 1, Payload::Interrupt {});
    until("late interrupt", || {
        world.node(0).session.read_commands().unwrap().len() == 5
    })
    .await;
    dispatch(&world, usize::MAX, &mut log);
    expected.push(("late".into(), Status::Superseded));
    world.reboot_node(0).await;
    dispatch(&world, usize::MAX, &mut log);
    assert_eq!(log, expected);
    assert_eq!(world.node(0).store.processed_commands().unwrap().len(), 5);
    until("replicated outcomes", || {
        world.online().all(|node| {
            let commands = node.session.read_commands().unwrap();
            commands.len() == 5
                && commands
                    .iter()
                    .all(|c| expected.contains(&(c.id.clone(), c.status)))
        })
    })
    .await;
});

fn settled_registry(world: &SimWorld) -> bool {
    let seq = world.net.edge.registry.lock().unwrap().seq;
    world.online().all(|n| {
        let doc = n.registry.doc().lock().unwrap();
        doc.cursor() == seq && doc.pending_len() == 0 && n.registry.stats().connected
    })
}

fn chat(id: &str, space: Option<&str>) -> Chat {
    serde_json::from_value(json!({
        "id":id, "spaceId":space, "deviceId":"node-0", "createdAt":"2025-06-01T00:00:00Z", "archived":false
    })).unwrap()
}

oracle!(oracle_registry_skew_gc_and_non_resurrection, |seed| {
    let world = SimWorld::new(seed).await;
    let room = &world.net.edge.registry;
    let space: Space = serde_json::from_value(json!({
        "id":"gone", "deviceId":"node-0", "createdAt":"2025-06-01T00:00:00Z", "path":"/gone"
    }))
    .unwrap();
    world.node(0).edit_registry(|d| {
        d.upsert_space(&space).unwrap();
        d.upsert_chat(&chat("child", Some("gone"))).unwrap();
        d.upsert_chat(&chat("live", None)).unwrap();
    });
    until("space and child", || settled_registry(&world)).await;
    let mut seen = [0; 3];
    let mut max_seen = 0;
    for (i, node) in world.online().enumerate() {
        let at = node.env.wall_ms();
        max_seen = max_seen.max(at);
        node.edit_registry(|d| {
            d.upsert_chat(&chat(&format!("new-{i}"), None)).unwrap();
            assert!(d.rename_chat("live", &node.id).unwrap());
            assert!(
                d.set_chat_seen("live", DateTime::from_timestamp_millis(at).unwrap())
                    .unwrap()
            );
        });
    }
    let mut sample = || {
        for (i, n) in world.online().enumerate() {
            let live = n
                .registry
                .doc()
                .lock()
                .unwrap()
                .chat("live")
                .unwrap()
                .unwrap();
            let ms = live.last_seen_at.unwrap().timestamp_millis();
            assert!(ms >= seen[i]);
            seen[i] = ms;
        }
    };
    for _ in 0..20 {
        sample();
        settle(5).await;
    }
    until("concurrent registry writes", || settled_registry(&world)).await;
    sample();
    assert_eq!(seen, [max_seen; 3]);

    let mobile = world.node(1);
    room.lock()
        .unwrap()
        .refuse_create(Some("held"), seed.is_multiple_of(2), false);
    mobile.edit_registry(|d| d.upsert_chat(&chat("held", None)).unwrap());
    until("refusal", || mobile.registry.stats().rejected > 0).await;
    mobile.edit_registry(|d| assert!(d.rename_chat("held", "saved rename").unwrap()));
    world.net.close(&mobile.id, 4409);
    until("retry held create", || {
        mobile.registry.stats().rejected >= 2
    })
    .await;
    settle(80).await;
    assert_eq!(mobile.registry.doc().lock().unwrap().pending_len(), 2);
    room.lock().unwrap().refuse_create(None, false, false);
    world.net.close(&mobile.id, 1006);
    until("held rename", || settled_registry(&world)).await;
    let before = mobile.registry.stats().full_resyncs;
    world.net.partition(REGISTRY, &mobile.id);
    world.node(2).edit_registry(|d| {
        assert!(d.delete_space("gone").unwrap().existed);
    });
    settle(150).await;
    assert!(
        mobile
            .registry
            .doc()
            .lock()
            .unwrap()
            .chat("child")
            .unwrap()
            .is_some()
    );
    assert!(
        world
            .node(0)
            .registry
            .doc()
            .lock()
            .unwrap()
            .chat_deleted("child")
    );
    {
        let mut edge = room.lock().unwrap();
        let now = world.node(2).env.wall_ms();
        edge.compact(now + RETENTION_MS - 1000);
        assert_eq!(edge.gc_floor, 0);
        edge.compact(now + RETENTION_MS + 1000);
        assert!(edge.gc_floor > mobile.registry.doc().lock().unwrap().cursor());
        assert!(
            !edge
                .rows
                .values()
                .any(|r| r.deleted || r.id == "child" || r.id == "gone")
        );
        edge.evict();
    }
    // A stale UPDATE from the isolated device cannot recreate a purged row.
    mobile.edit_registry(|d| assert!(d.rename_chat("child", "stale").unwrap()));
    world.net.heal_all();
    until("full state after tombstone GC", || {
        settled_registry(&world) && mobile.registry.stats().full_resyncs > before
    })
    .await;
    let mut reference = None;
    for n in world.online() {
        let doc = n.registry.doc().lock().unwrap();
        let mut chats = doc.read_chats().unwrap();
        chats.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(chats.len(), 5);
        assert!(
            chats
                .iter()
                .all(|c| c.space_id.is_none() && c.id != "child")
        );
        assert!(doc.read_spaces().unwrap().is_empty());
        assert_eq!(
            doc.chat("held").unwrap().unwrap().title.as_deref(),
            Some("saved rename")
        );
        assert_eq!(
            doc.chat("live")
                .unwrap()
                .unwrap()
                .last_seen_at
                .unwrap()
                .timestamp_millis(),
            max_seen
        );
        assert_eq!(reference.get_or_insert_with(|| chats.clone()), &chats);
    }
    assert!(
        room.lock()
            .unwrap()
            .rows
            .values()
            .all(|r| r.id != "child" && r.id != "gone")
    );
});

// Damage only the redundant outbox index in this private database. This
// exercises quarantine and salvage with every committed table still readable.
fn damage_index(path: &std::path::Path) {
    use std::io::{Seek, SeekFrom, Write};
    let db = rusqlite::Connection::open(path).unwrap();
    let page: u64 = db
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name='chat_outbox_doc'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let size: u64 = db
        .pragma_query_value(None, "page_size", |r| r.get(0))
        .unwrap();
    drop(db);
    assert!(page > 1);
    let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start((page - 1) * size)).unwrap();
    file.write_all(&[0xff; 16]).unwrap();
    file.sync_all().unwrap();
}

oracle!(oracle_store_durability_and_recovery, |seed| {
    let rng = SimEntropy::new(seed);
    let dir = tempfile::tempdir().unwrap();
    let store = DocsStore::open(dir.path()).unwrap();
    let doc = SessionDoc::from_doc(LoroDoc::new());
    doc.doc().set_peer_id(rng.peer_id()).unwrap();
    doc.write_user_message("base", "device", "base", EPOCH_MS)
        .unwrap();
    let mut cursor = rng.u64() % 1000 + 1;
    let base = store
        .save_base_snapshot(DOC, &doc.export_snapshot().unwrap(), cursor, 1)
        .unwrap();
    let mut committed = Vec::new();
    let mut version = 0;
    for i in 0..3 {
        let before = doc.doc().oplog_vv();
        let id = rng.uuid_v4();
        doc.write_user_message(&id, "device", &format!("delta {i}"), EPOCH_MS + i)
            .unwrap();
        let bytes = doc.export(ExportMode::updates(&before)).unwrap();
        if i == 0 {
            let busy = Arc::new(AtomicBool::new(true));
            let first = busy.clone();
            store.set_fault_hook(Some(Arc::new(move |_| {
                first
                    .swap(false, Ordering::Relaxed)
                    .then_some(StoreFault::Busy)
            })));
            store.enqueue_chat_update(DOC, &id, &bytes).unwrap();
            assert!(!busy.load(Ordering::Relaxed));
            store.set_fault_hook(None);
        } else {
            store.set_fault_hook(Some(Arc::new(|_| Some(StoreFault::Full))));
            assert!(store.enqueue_chat_update(DOC, &id, &bytes).is_err());
            store.set_fault_hook(None);
            assert_eq!(store.pending_chat_updates(DOC).unwrap(), committed);
            store.enqueue_chat_update(DOC, &id, &bytes).unwrap();
        }
        cursor += 1 + rng.u64() % 17;
        assert!(
            store
                .append_snapshot_delta(DOC, base, &bytes, cursor)
                .unwrap()
        );
        assert_eq!(store.snapshot_cursor(DOC).unwrap(), cursor);
        committed.push((id, bytes));
        store.schedule_sync_job(DOC, "wake").unwrap();
        let next = store.sync_job_version(DOC, "wake").unwrap().unwrap();
        assert!(next > version);
        version = next;
    }
    let merged = doc.export_snapshot().unwrap();
    store.set_fault_hook(Some(Arc::new(|_| Some(StoreFault::Full))));
    assert!(store.save_snapshot(DOC, &merged).is_err());
    store.set_fault_hook(None);
    assert_eq!(store.snapshot_cursor(DOC).unwrap(), cursor);
    store.save_snapshot(DOC, &merged).unwrap();
    assert_eq!(store.snapshot_cursor(DOC).unwrap(), cursor);
    assert_eq!(store.snapshot_delta_stats(DOC).unwrap(), (0, 0));
    assert!(
        !store
            .append_snapshot_delta(DOC, base, &committed[0].1, cursor + 1)
            .unwrap()
    );
    store.complete_sync_job(DOC, "wake", version).unwrap();
    let path = store.path().to_owned();
    drop(store);
    damage_index(&path);
    let recovered = DocsStore::open(dir.path()).unwrap();
    let recovery = recovered
        .recovery()
        .expect("damaged index should force salvage");
    assert!(recovery.kept_at.exists() && recovery.salvaged_rows >= committed.len());
    assert_eq!(recovered.pending_chat_updates(DOC).unwrap(), committed);
    assert_eq!(recovered.snapshot_cursor(DOC).unwrap(), cursor);
    let restored = SessionDoc::from_doc(LoroDoc::new());
    restored
        .import(&recovered.load_snapshot(DOC).unwrap().unwrap())
        .unwrap();
    assert_eq!(doc.doc().oplog_vv(), restored.doc().oplog_vv());
    assert_eq!(
        doc.read_entries().unwrap(),
        restored.read_entries().unwrap()
    );
    recovered.schedule_sync_job(DOC, "wake").unwrap();
    let next = recovered.sync_job_version(DOC, "wake").unwrap().unwrap();
    assert!(next > version);
    recovered.complete_sync_job(DOC, "wake", version).unwrap();
    assert_eq!(recovered.sync_job_version(DOC, "wake").unwrap(), Some(next));

    let net = SimNetwork::new(seed);
    let endpoint = net.endpoint("device");
    for status in [429, 503] {
        net.inject("device", CHAT, Fault::Http(status));
        assert!(
            matches!(endpoint.fetch_rows(0).await,Err(SyncError::Throttled { message, .. }) if message.contains(&status.to_string()))
        );
    }
    for (id, bytes) in &committed {
        net.inject(CHAT, "device", Fault::DropAck);
        assert!(endpoint.push(id.clone(), bytes.clone()).await.is_err());
        let ack = endpoint.push(id.clone(), bytes.clone()).await.unwrap();
        assert_eq!(serde_json::from_str::<Value>(&ack).unwrap()["dup"], true);
        recovered.acknowledge_chat_update(DOC, id).unwrap();
    }
    assert_eq!(
        net.edge.chat.lock().unwrap().head_seq,
        committed.len() as u64
    );
    drop(recovered);
    let clean = DocsStore::open(dir.path()).unwrap();
    assert!(clean.recovery().is_none());
    assert_eq!(clean.snapshot_cursor(DOC).unwrap(), cursor);
    assert!(!clean.has_pending_chat_updates(DOC).unwrap());
});

oracle!(oracle_rpc_liveness_and_initial_zombie, |seed| {
    let net = SimNetwork::new(seed);
    let start = Instant::now();
    let zombie = SimDeviceLink::dial(net.clone(), "mobile", true).await;
    let mut closed = zombie.link.closed();
    let rpc = zombie.link.client();
    let mut request = Box::pin(rpc.call("drop", Value::Null));
    assert!(futures::poll!(&mut request).is_pending());
    assert_eq!(rpc.outstanding(), 1);
    drop(request);
    assert_eq!(rpc.outstanding(), 0);
    assert!(
        timeout(
            Duration::from_millis(80 + seed % 100),
            rpc.call("timeout", Value::Null)
        )
        .await
        .is_err()
    );
    assert_eq!(rpc.outstanding(), 0);
    closed.changed().await.unwrap();
    assert_eq!(closed.borrow().as_deref(), Some("host echo silent"));
    assert!(start.elapsed() <= Duration::from_millis(20_001));
    assert!(zombie.relay.pongs.load(Ordering::Relaxed) > 0);
    assert!(zombie.relay.echoes.load(Ordering::Relaxed) > 0);
    assert_eq!(zombie.relay.cancels.load(Ordering::Relaxed), 2);
    let healthy = SimDeviceLink::dial(net, "desktop", false).await;
    settle(42_000).await;
    assert!(!healthy.link.is_closed());
    assert!(healthy.relay.echoes.load(Ordering::Relaxed) >= 4);
});

fn extend(value: &mut Value, rng: &SimEntropy) {
    value[format!("future_{}", rng.u64())] = match rng.u64() % 4 {
        0 => json!([null, false, {"more":rng.uuid_v4()}]),
        1 => json!(rng.u64()),
        2 => json!({"unknown":"🦀","fields":[1,2,3]}),
        _ => Value::Null,
    };
}

fn wire<T: DeserializeOwned + Serialize>(known: Value, rng: &SimEntropy) {
    let original = serde_json::from_value::<T>(known.clone()).unwrap();
    let canonical = serde_json::to_value(original).unwrap();
    for (name, field) in known.as_object().unwrap() {
        assert_eq!(
            &canonical[name],
            field,
            "{} dropped {name}",
            std::any::type_name::<T>()
        );
    }
    let mut future = canonical.clone();
    extend(&mut future, rng);
    // Forward through the old peer, then read again at the next peer.
    let old: T = serde_json::from_slice(&serde_json::to_vec(&future).unwrap()).unwrap();
    let next: T = serde_json::from_slice(&serde_json::to_vec(&old).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(next).unwrap(), canonical);
}

oracle!(oracle_mixed_version_wire_compat, |seed| {
    let rng = SimEntropy::new(seed);
    let id = rng.uuid_v4();
    let flag = rng.u64().is_multiple_of(2);
    wire::<cielon_proto::OrgPolicies>(
        json!({"allowLocalVaultLeases":flag,"orgCloudMemberMonthlyCreditCap":rng.u64(),"allowWholeOrgShare":!flag}),
        &rng,
    );
    wire::<cielon_proto::OrgFeatures>(
        json!({"multiplayer":flag,"driving":!flag,"orgCloud":flag,"orgCatalog":!flag}),
        &rng,
    );
    wire::<cielon_proto::SharedPeerGrant>(
        json!({"chatId":id,"userId":"u","orgId":"o","allowFileWrite":flag,"ownerOnlyApprovals":!flag,"expiresAt":EPOCH_MS}),
        &rng,
    );
    // ChatConfig's public serde conversion goes through private WireChatConfig.
    let config = json!({"harness":"codex","model":id,"sandbox":"future-sandbox","reasoning":"future-effort","modelOptions":{"tier":seed}});
    wire::<cielon_proto::ChatConfig>(config.clone(), &rng);
    let lease = json!({"hostDeviceId":"host","voice":{"sessionId":id,"generation":seed,"token":rng.uuid_v4()}});
    wire::<remote::Capabilities>(
        json!({"protocol":remote::CAPABILITY,"clientWebrtc":flag,"voices":["v"]}),
        &rng,
    );
    wire::<remote::Prepare>(json!({"attemptKey":id,"config":config,"voice":"v"}), &rng);
    wire::<remote::Prepared>(
        json!({"lease":lease,"chatId":id,"voices":["v"],"heartbeatSeconds":5,"leaseSeconds":15}),
        &rng,
    );
    wire::<remote::Negotiate>(
        json!({"lease":lease,"negotiationId":id,"offer":"v=0"}),
        &rng,
    );
    wire::<remote::Negotiated>(json!({"negotiationId":id,"answer":"v=0"}), &rng);
    wire::<remote::Confirm>(json!({"lease":lease,"negotiationId":id,"muted":flag}), &rng);
    wire::<remote::Report>(
        json!({"lease":lease,"sequence":seed,"muted":flag,"state":"ready"}),
        &rng,
    );
    wire::<remote::Envelope<remote::Ack>>(
        json!({"targetDeviceId":id,"payload":{"sequence":seed}}),
        &rng,
    );
    wire::<remote::Cancel>(json!({"attemptKey":id}), &rng);
    // Registry operations are called RowOp in cielon-doc.
    wire::<RowOp>(
        json!({"kind":"chats","id":id,"op":"upsert","hlc":cielon_doc::encode_hlc(EPOCH_MS,42,"d"),"set":{"title":id}}),
        &rng,
    );
    wire::<ErrorHeader>(
        json!({"code":"unknown","message":id,"batchId":id,"reason":"new","commandId":id,"feature":"test"}),
        &rng,
    );
    // StateHeader is receive-only. Compare every typed field after injection.
    let mut state = json!({"headSeq":seed,"seqFloor":seed/2,"checkpointSize":rng.u64(),"checkpointSeq":seed/2,
        "rowCount":5,"rowBytes":125,"role":"driver","frozen":flag,"archived":!flag});
    let known: StateHeader = serde_json::from_value(state.clone()).unwrap();
    extend(&mut state, &rng);
    assert_eq!(serde_json::from_value::<StateHeader>(state).unwrap(), known);
});
