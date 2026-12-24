use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    task::{Context, Poll, Waker},
};

use serde_json::{Value as Json, json};
use zgx_script::{GuardKind, Value, testing::TestApp};

use crate::{
    HostEnv, auth, chat,
    engine::{
        self,
        rpc::{Rpc, RpcLoopback},
    },
    install_for_test,
    plugins::preview::{self, ALLOWED_IN_PREVIEW, Preview},
};

/// RAII guard ensuring thread-local host/engine/preview state is cleanly reset
/// even if an assertion panics.
struct TestResetGuard;

impl TestResetGuard {
    fn new() -> Self {
        HostEnv::reset_all();
        Self
    }
}

impl Drop for TestResetGuard {
    fn drop(&mut self) {
        HostEnv::reset_all();
    }
}

#[derive(Clone, Debug)]
struct ActiveWatch {
    id: u64,
    method: String,
    params: Json,
}

#[derive(Default)]
struct ServerState {
    loopback: Option<RpcLoopback>,
    watches: BTreeMap<u64, ActiveWatch>,
    watch_history: Vec<ActiveWatch>,
    cancelled_watches: Vec<u64>,
    calls: Vec<(String, Json)>,
    rpc_failures: HashMap<String, String>,
    rpc_responses: HashMap<String, Json>,
    held_methods: BTreeSet<String>,
    held_requests: Vec<(u64, String, Json)>,
    workspace_scope: String,
    initial_watch_frames: HashMap<String, Vec<Json>>,
}

/// Deterministic in-process mock Engine RPC server over `Rpc::loopback`
/// (zero TCP sockets, zero child processes).
#[derive(Clone)]
struct MockEngineServer {
    state: Rc<RefCell<ServerState>>,
}

impl MockEngineServer {
    fn new() -> (Self, Rpc) {
        let (rpc, loopback) = Rpc::loopback();
        let state = ServerState {
            loopback: Some(loopback),
            workspace_scope: "local".into(),
            ..ServerState::default()
        };
        (
            Self {
                state: Rc::new(RefCell::new(state)),
            },
            rpc,
        )
    }

    fn set_workspace_scope(&self, scope: &str) {
        self.state.borrow_mut().workspace_scope = scope.to_owned();
    }

    fn fail_rpc(&self, method: &str, err: impl Into<String>) {
        self.state
            .borrow_mut()
            .rpc_failures
            .insert(method.to_owned(), err.into());
    }

    fn clear_rpc_failure(&self, method: &str) {
        self.state.borrow_mut().rpc_failures.remove(method);
    }

    #[allow(dead_code)]
    fn set_rpc_response(&self, method: &str, response: Json) {
        self.state
            .borrow_mut()
            .rpc_responses
            .insert(method.to_owned(), response);
    }

    fn hold_rpc(&self, method: &str) {
        self.state.borrow_mut().held_methods.insert(method.to_owned());
    }

    fn release_rpc(&self, method: &str) {
        self.state.borrow_mut().held_methods.remove(method);
    }

    #[allow(dead_code)]
    fn set_initial_watch_frame(&self, method: &str, item: Json) {
        self.state
            .borrow_mut()
            .initial_watch_frames
            .insert(method.to_owned(), vec![item]);
    }

    /// Push a watch item frame to every currently active watch matching `method`.
    /// Returns how many active watches received the frame.
    fn emit_watch_frame(&self, method: &str, item: Json) -> usize {
        let st = self.state.borrow();
        let Some(lb) = &st.loopback else {
            return 0;
        };
        let mut sent = 0;
        for watch in st.watches.values().filter(|w| w.method == method) {
            lb.push_frame(json!({ "id": watch.id, "item": item }));
            sent += 1;
        }
        sent
    }

    /// Push a watch item frame to every active watch matching `method` and `chatId`.
    fn emit_watch_frame_for_chat(&self, method: &str, chat_id: &str, item: Json) -> usize {
        let st = self.state.borrow();
        let Some(lb) = &st.loopback else {
            return 0;
        };
        let mut sent = 0;
        for watch in st.watches.values().filter(|w| {
            w.method == method && w.params.get("chatId").and_then(Json::as_str) == Some(chat_id)
        }) {
            lb.push_frame(json!({ "id": watch.id, "item": item }));
            sent += 1;
        }
        sent
    }

    /// Simulate an abrupt engine disconnect from the server side.
    fn drop_connection(&self, reason: &str) {
        let mut st = self.state.borrow_mut();
        if let Some(lb) = &st.loopback {
            lb.close_server(reason);
        }
        st.watches.clear();
        st.held_requests.clear();
    }

    /// Create a fresh loopback connection and attach it to the thread-local `Engine`.
    fn reconnect(&self) -> Rpc {
        let (rpc, loopback) = Rpc::loopback();
        {
            let mut st = self.state.borrow_mut();
            st.loopback = Some(loopback);
            st.watches.clear();
            st.held_requests.clear();
        }
        engine::get().with_test_rpc(rpc.clone());
        rpc
    }

    fn client_closing(&self) -> bool {
        self.state
            .borrow()
            .loopback
            .as_ref()
            .is_some_and(RpcLoopback::client_closing)
    }

    fn active_watches(&self, method: &str) -> Vec<ActiveWatch> {
        self.state
            .borrow()
            .watches
            .values()
            .filter(|w| w.method == method)
            .cloned()
            .collect()
    }

    fn active_watch_methods(&self) -> BTreeSet<String> {
        self.state
            .borrow()
            .watches
            .values()
            .map(|w| w.method.clone())
            .collect()
    }

    fn watch_history(&self, method: &str) -> Vec<ActiveWatch> {
        self.state
            .borrow()
            .watch_history
            .iter()
            .filter(|w| w.method == method)
            .cloned()
            .collect()
    }

    fn cancelled_watches(&self) -> Vec<u64> {
        self.state.borrow().cancelled_watches.clone()
    }

    fn calls(&self, method: &str) -> Vec<Json> {
        self.state
            .borrow()
            .calls
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }

    fn all_calls(&self) -> Vec<(String, Json)> {
        self.state.borrow().calls.clone()
    }

    fn clear_history(&self) {
        let mut st = self.state.borrow_mut();
        st.calls.clear();
        st.watch_history.clear();
        st.cancelled_watches.clear();
    }

    /// Drain outbound frames sent by the client, track/cancel watches, and reply to RPC calls.
    fn tick(&self) {
        let outbound = {
            let st = self.state.borrow();
            let Some(lb) = &st.loopback else {
                return;
            };
            lb.drain_outbound()
        };

        for frame in outbound {
            let Some(id) = frame.get("id").and_then(Json::as_u64) else {
                continue;
            };
            if frame.get("cancel").and_then(Json::as_bool) == Some(true) {
                let mut st = self.state.borrow_mut();
                st.watches.remove(&id);
                st.cancelled_watches.push(id);
                continue;
            }
            let method = frame["method"].as_str().unwrap_or_default().to_owned();
            let params = frame["params"].clone();

            let is_watch = method.starts_with("Watch") || method == "AuthStatus";
            if is_watch {
                let initial = {
                    let mut st = self.state.borrow_mut();
                    let watch = ActiveWatch {
                        id,
                        method: method.clone(),
                        params,
                    };
                    st.watches.insert(id, watch.clone());
                    st.watch_history.push(watch);
                    st.initial_watch_frames.get(&method).cloned()
                };
                if let Some(items) = initial {
                    let st = self.state.borrow();
                    if let Some(lb) = &st.loopback {
                        for item in items {
                            lb.push_frame(json!({ "id": id, "item": item }));
                        }
                    }
                }
                continue;
            }

            let reply = {
                let mut st = self.state.borrow_mut();
                st.calls.push((method.clone(), params.clone()));
                if st.held_methods.contains(&method) {
                    st.held_requests.push((id, method, params));
                    None
                } else if let Some(err) = st.rpc_failures.get(&method).cloned() {
                    Some(json!({ "id": id, "err": err }))
                } else if let Some(custom) = st.rpc_responses.get(&method).cloned() {
                    Some(json!({ "id": id, "ok": custom }))
                } else {
                    Some(json!({ "id": id, "ok": default_rpc_reply(&method, &st.workspace_scope) }))
                }
            };

            if let Some(reply) = reply {
                let st = self.state.borrow();
                if let Some(lb) = &st.loopback {
                    lb.push_frame(reply);
                }
            }
        }
    }
}

fn default_rpc_reply(method: &str, workspace_scope: &str) -> Json {
    match method {
        "EngineInfo" => json!({
            "workspaceScope": workspace_scope,
            "build": "test-build",
            "capabilities": ["message-queue-v1", "attachment-store-v1", "interface-v1"]
        }),
        "LocalDevice" => json!({ "deviceId": "dev-local" }),
        "AccessToken" => json!({ "token": "test-access-token", "expiresAt": 4_000_000_000i64 }),
        "SelectOrg" => json!({ "ok": true, "workspaceScope": "synced" }),
        "StopEngine" => json!({ "ok": true }),
        "QueueMessage" => json!({ "ok": true }),
        "Mutate" => json!({ "ok": true }),
        "ListHarnesses" => json!({ "harnesses": [] }),
        "ListModels" => json!({ "models": [] }),
        "NativeIdentity" => json!({ "activeWorkspace": { "kind": "local" } }),
        "PluginSigningKey" => json!({ "keys": [] }),
        "ListOrgCatalogKeys" => json!({ "keys": [] }),
        _ => json!({ "ok": true }),
    }
}

fn ui_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui")
}

struct HeadlessHarness {
    _reset: TestResetGuard,
    _tmp: tempfile::TempDir,
    app: TestApp,
    server: MockEngineServer,
    rpc: Rpc,
}

impl HeadlessHarness {
    fn boot_app_luau() -> Self {
        Self::boot_with(ui_dir().join("app.luau"), |_| {})
    }

    fn boot_with(entry: PathBuf, configure_server: impl FnOnce(&MockEngineServer)) -> Self {
        let reset = TestResetGuard::new();
        let tmp = tempfile::tempdir().expect("isolated headless harness dir");
        let data_dir = tmp.path().join("data");
        let storage_dir = tmp.path().join("state");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&storage_dir).unwrap();

        let (server, rpc) = MockEngineServer::new();
        configure_server(&server);

        let env = HostEnv {
            width: 1280.,
            height: 800.,
            window: "main",
            storage: Some(storage_dir),
        };

        let engine = engine::get();
        engine.set_test_data_dir(Some(data_dir));

        let app = TestApp::with_spare_time(move |runtime| install_for_test(runtime, entry, &env));
        app.ui.scene.borrow_mut().resize(1280., 800.);

        engine.enable_test_tasks();
        engine.with_test_rpc(rpc.clone());

        let mut harness = Self {
            _reset: reset,
            _tmp: tmp,
            app,
            server,
            rpc,
        };
        harness.pump_rounds(6);
        harness
    }

    fn pump(&mut self) {
        let eng = engine::get();
        self.server.tick();
        eng.drain_test_tasks(&self.app.executor);
        self.app.executor.borrow_mut().tick();
        self.server.tick();
        eng.drain_test_tasks(&self.app.executor);
        self.app.executor.borrow_mut().tick();
        self.app.spend_spare_time();
        self.app.frame();
        eng.drain_test_tasks(&self.app.executor);
        self.server.tick();
    }

    fn pump_rounds(&mut self, n: usize) {
        for _ in 0..n {
            self.pump();
        }
    }

    fn seed_baseline_workspace(&mut self, chats: Json, sessions: Json) {
        let now_ms = 1_700_000_000_000i64;
        self.server.emit_watch_frame(
            "AuthStatus",
            json!({
                "state": "signedIn",
                "user": { "id": "cid_harness", "email": "harness@cielon.test", "name": "Harness User" },
                "orgId": null
            }),
        );
        self.server.emit_watch_frame(
            "WatchDevices",
            json!([{ "id": "dev-local", "name": "Harness Mac", "platform": "macos", "lastSeenAt": now_ms }]),
        );
        self.server.emit_watch_frame(
            "WatchSpaces",
            json!([{ "id": "space-1", "name": "Cielon", "path": "/workspace/cielon", "deviceId": "dev-local" }]),
        );
        self.server.emit_watch_frame(
            "WatchSidebarPreferences",
            json!({ "pinned": [], "sections": [] }),
        );
        self.server
            .emit_watch_frame("WatchConnectivity", json!({ "online": true }));
        self.server.emit_watch_frame("WatchHeldSends", json!([]));
        self.server
            .emit_watch_frame("WatchPlugins", json!({ "plugins": [] }));
        self.server.emit_watch_frame("WatchThemes", json!({}));
        self.server.emit_watch_frame("WatchChats", chats);
        self.server.emit_watch_frame("WatchSessions", sessions);
        self.pump_rounds(6);
    }

    fn shared_json(&self, key: &str) -> Json {
        let shared = self.app.host.shared(key, Value::Nil);
        shared.with_untracked(|v| serde_json::from_str(&v.to_json()).unwrap_or(Json::Null))
    }

    fn assert_healthy(&self, context: &str) {
        assert_eq!(
            self.app.error(),
            None,
            "{context}: real app.luau errored: {:?}",
            self.app.error()
        );
        let oscillations: Vec<String> = self
            .app
            .host
            .warnings()
            .into_iter()
            .filter(|w| w.contains("did not settle"))
            .collect();
        assert!(
            oscillations.is_empty(),
            "{context}: layout oscillation warnings detected: {oscillations:?}"
        );
    }
}

fn chat_row(id: &str, title: &str) -> Json {
    json!({
        "id": id,
        "title": title,
        "spaceId": "space-1",
        "deviceId": "dev-local",
        "updatedAt": 1_700_000_000_000i64,
        "config": { "harness": "codex" }
    })
}

fn session_row(chat_id: &str, status: &str) -> Json {
    json!({
        "chatId": chat_id,
        "status": status,
        "deviceId": "dev-local",
        "updatedAt": 1_700_000_000_000i64
    })
}

fn transcript_reset_pair(user_text: &str, reply_text: &str, streaming: bool) -> Json {
    let status = if streaming { "streaming" } else { "complete" };
    json!({
        "reset": [
            {
                "id": "u1",
                "role": "user",
                "createdAt": 1_700_000_001_000i64,
                "parts": [{ "id": "p-user", "kind": "text", "text": user_text }]
            },
            {
                "id": "a1",
                "role": "assistant",
                "status": status,
                "createdAt": 1_700_000_002_000i64,
                "parts": [
                    { "id": "r0", "kind": "reasoning", "text": "Checking workspace state." },
                    { "id": "t1", "kind": "text", "text": reply_text }
                ]
            }
        ]
    })
}

// ============================================================================
// Journey (a): Real `app.luau` Boot & Live Session/Transcript Streaming
// ============================================================================
#[test]
fn journey_a_real_app_luau_boot_and_live_session_transcript_streaming() {
    let mut h = HeadlessHarness::boot_app_luau();
    h.assert_healthy("initial boot");

    h.seed_baseline_workspace(
        json!([chat_row("chat-stream-1", "Streaming Harness Chat")]),
        json!([session_row("chat-stream-1", "running")]),
    );

    // Verify real `sessions` Rust module populated the Luau `sessions` shared state.
    let sessions_json = h.shared_json("sessions");
    let listed = sessions_json["chats"]
        .as_array()
        .expect("sessions.chats array");
    assert!(
        listed.iter().any(|s| s["id"] == "chat-stream-1"),
        "expected chat-stream-1 in real sessions state: {sessions_json}"
    );

    // Open the session directly through real `app.luau`'s sidebar UI so the full
    // Luau router -> `chat/store.luau` -> `chat.open` -> `chat.rs` -> `WatchDocMessages` chain executes.
    let tree_before = h.app.tree();
    assert!(
        tree_before.contains("Streaming Harness Chat"),
        "real app.luau sidebar should render Streaming Harness Chat:\n{}",
        tree_before.lines().take(60).collect::<Vec<_>>().join("\n")
    );
    h.app.click(r#"role:button "Streaming Harness Chat""#);
    h.pump_rounds(6);

    assert!(
        !h.server.active_watches("WatchDocMessages").is_empty(),
        "opening chat in app.luau must subscribe WatchDocMessages on MockEngineServer"
    );

    // Push `WatchDocMessages` reset + 50 streaming `append` deltas.
    let delivered = h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-stream-1",
        transcript_reset_pair("Stream fifty words", "", true),
    );
    assert_eq!(delivered, 1);
    h.pump_rounds(3);

    let mut total_len = 0usize;
    let mut expected_text = String::new();
    for i in 0..50usize {
        let chunk = format!("tok{i:02} ");
        total_len += chunk.len();
        expected_text.push_str(&chunk);
        let n = h.server.emit_watch_frame_for_chat(
            "WatchDocMessages",
            "chat-stream-1",
            json!({
                "upsert": [],
                "remove": [],
                "append": [{ "entry": "a1", "part": "t1", "text": chunk, "len": total_len }],
                "count": 2
            }),
        );
        assert_eq!(n, 1, "delta {i} must hit active WatchDocMessages");
        // Pump every 5 deltas and on final delta to test both coalesced and incremental frames.
        if i % 5 == 4 || i == 49 {
            h.pump_rounds(2);
        }
    }
    h.pump_rounds(6);

    h.assert_healthy("after 50 streaming deltas");

    // Assert Rust -> Luau shared state received all 50 chunks cleanly.
    let draft = h.shared_json("chat.draft");
    assert_eq!(draft["part"], "t1");
    assert_eq!(
        draft["part_text"].as_str(),
        Some(expected_text.as_str()),
        "chat.draft must contain all 50 streamed chunks"
    );

    let messages = h.shared_json("chat.messages");
    let rows = messages.as_array().expect("chat.messages array");
    assert_eq!(rows.len(), 2, "expected user + assistant rows: {messages}");

    // Assert real `app.luau` rendered UI scene nodes contain BOTH the user prompt and the full
    // 50-chunk streamed assistant response (`tok00` .. `tok49`) untruncated!
    let tree_after = h.app.tree();
    assert!(
        tree_after.contains("Stream fifty words"),
        "user prompt missing from rendered app.luau tree"
    );
    let transcript_node = h.app.find("transcript").expect("transcript node");
    let reply_rendered = {
        let scene = h.app.ui.scene.borrow();
        let mut out = String::new();
        let mut stack = vec![transcript_node];
        while let Some(n) = stack.pop() {
            let chunk: Option<&str> = match scene.kind(n) {
                zgx::scene::NodeKind::Text { text, .. } => Some(text.as_ref()),
                zgx::scene::NodeKind::RichText { text } => Some(text.text()),
                _ => None,
            };
            if let Some(chunk) = chunk {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(chunk);
            }
            stack.extend(scene.children(n).iter().rev());
        }
        out
    };
    assert!(
        reply_rendered.contains(expected_text.trim()),
        "full 50-chunk streamed assistant response missing from rendered Reply DOM: {reply_rendered:?}"
    );
}

// ============================================================================
// Journey (b): Delta Mismatch Recovery & `let_go` Cache Safety
// ============================================================================
#[test]
fn journey_b_delta_mismatch_recovery_and_let_go_cache_safety() {
    let mut h = HeadlessHarness::boot_app_luau();
    h.seed_baseline_workspace(
        json!([
            chat_row("chat-corrupt", "Corrupt Stream Chat"),
            chat_row("chat-clean", "Clean Sibling Chat"),
        ]),
        json!([
            session_row("chat-corrupt", "running"),
            session_row("chat-clean", "idle"),
        ]),
    );

    // 1. Open `chat-corrupt` and deliver a clean initial reset.
    h.app.click(r#"role:button "Corrupt Stream Chat""#);
    h.pump_rounds(5);
    let initial_watches = h.server.watch_history("WatchDocMessages");
    assert_eq!(initial_watches.len(), 1);
    let first_watch_id = initial_watches[0].id;

    h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-corrupt",
        transcript_reset_pair("Initial clean prompt", "Initial clean reply", true),
    );
    h.pump_rounds(4);
    assert_eq!(
        h.shared_json("chat.messages").as_array().map(Vec::len),
        Some(2)
    );

    // 2. Inject an invalid `orderSum` mismatch mid-stream -> must cancel old watch and resubscribe!
    h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-corrupt",
        json!({
            "upsert": [],
            "remove": [],
            "append": [{ "entry": "a1", "part": "t1", "text": " CORRUPT_ORDER", "len": 33 }],
            "count": 2,
            "orderSum": 0xDEAD_BEEF_u64
        }),
    );
    h.pump_rounds(4);

    assert!(
        h.server.cancelled_watches().contains(&first_watch_id),
        "orderSum mismatch must cancel stale WatchDocMessages watch {first_watch_id}"
    );
    let watches_after_mismatch = h.server.watch_history("WatchDocMessages");
    assert_eq!(
        watches_after_mismatch.len(),
        2,
        "orderSum mismatch must automatically resubscribe WatchDocMessages"
    );
    assert!(
        watches_after_mismatch[1].params.get("known").is_none(),
        "resubscribed WatchDocMessages after corruption must NOT send stale `known` checksums: {:?}",
        watches_after_mismatch[1].params
    );

    // 3. Switch chats to `chat-clean` BEFORE the resubscribed reset arrives ->
    //    `chat-corrupt` MUST NOT be cached in `let_go`!
    h.app.click(r#"role:button "Clean Sibling Chat""#);
    h.pump_rounds(5);
    assert!(
        !chat::let_go_ids().contains(&"chat-corrupt".to_owned()),
        "rebuilding/corrupted chat must NEVER be cached in let_go: {:?}",
        chat::let_go_ids()
    );

    // Deliver a clean reset for `chat-clean` so switching back verifies clean caching vs rebuild safety.
    h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-clean",
        transcript_reset_pair("Clean prompt", "Clean reply", false),
    );
    h.pump_rounds(4);

    // Switch back to `chat-corrupt`: `chat-clean` IS cached, `chat-corrupt` requests a fresh reset (no `known`).
    h.app.click(r#"role:button "Corrupt Stream Chat""#);
    h.pump_rounds(5);
    assert!(
        chat::let_go_ids().contains(&"chat-clean".to_owned()),
        "clean chat should be cached in let_go when switching away"
    );
    let latest_corrupt_watch = h
        .server
        .active_watches("WatchDocMessages")
        .into_iter()
        .find(|w| w.params["chatId"] == "chat-corrupt")
        .expect("active WatchDocMessages for chat-corrupt");
    assert!(
        latest_corrupt_watch.params.get("known").is_none(),
        "re-opening previously corrupted chat must not send cached `known`: {:?}",
        latest_corrupt_watch.params
    );

    // 4. Deliver clean recovery reset, then inject a `len` mismatch mid-stream ->
    //    verify automatic resubscribe + clean recovery with zero corrupted text.
    h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-corrupt",
        transcript_reset_pair("Recovered prompt", "Hello", true),
    );
    h.pump_rounds(4);
    let watch_before_len_err = h
        .server
        .active_watches("WatchDocMessages")
        .last()
        .unwrap()
        .id;

    h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-corrupt",
        json!({
            "upsert": [],
            "remove": [],
            "append": [{ "entry": "a1", "part": "t1", "text": " world", "len": 9999 }],
            "count": 2
        }),
    );
    h.pump_rounds(4);
    assert!(
        h.server.cancelled_watches().contains(&watch_before_len_err),
        "append len mismatch must cancel stale WatchDocMessages"
    );
    let recovery_watch = h
        .server
        .active_watches("WatchDocMessages")
        .into_iter()
        .find(|w| w.params["chatId"] == "chat-corrupt")
        .expect("resubscribed WatchDocMessages after len mismatch");
    assert_ne!(recovery_watch.id, watch_before_len_err);
    assert!(recovery_watch.params.get("known").is_none());

    // Deliver final clean reset and verify UI recovers completely.
    h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-corrupt",
        transcript_reset_pair("Recovered prompt", "Hello clean world", false),
    );
    h.pump_rounds(5);
    h.assert_healthy("after delta mismatch recovery");
    assert!(
        h.app.tree().contains("Hello clean world"),
        "clean recovered transcript text should render"
    );
    assert!(
        !h.app.tree().contains("CORRUPT_ORDER"),
        "corrupted delta text must never appear in UI"
    );
}

// ============================================================================
// Journey (c): Disconnect & Re-Subscription Matrix
// ============================================================================
#[test]
fn journey_c_disconnect_and_resubscription_matrix() {
    let mut h = HeadlessHarness::boot_app_luau();
    h.seed_baseline_workspace(
        json!([chat_row("chat-reconn", "Reconnect Matrix Chat")]),
        json!([session_row("chat-reconn", "running")]),
    );

    h.app.click(r#"role:button "Reconnect Matrix Chat""#);
    h.pump_rounds(6);

    let expected_watches = [
        "AuthStatus",
        "WatchChats",
        "WatchDevices",
        "WatchSessions",
        "WatchSpaces",
        "WatchSidebarPreferences",
        "WatchConnectivity",
        "WatchHeldSends",
        "WatchDocMessages",
        "WatchQueue",
        "WatchWaitingMessages",
        "WatchMissionBoard",
        "WatchThemes",
        "WatchPlugins",
    ];
    let active_before = h.server.active_watch_methods();
    for method in expected_watches {
        assert!(
            active_before.contains(method),
            "expected watch `{method}` active before disconnect; active={active_before:?}"
        );
    }

    // Hold a real in-flight `Pending::Call` right before dropping the connection.
    h.server.hold_rpc("Mutate");
    let old_rpc = h.rpc.clone();
    let mut inflight = old_rpc.call("Mutate", json!({ "op": "noop" }));
    h.pump_rounds(2);
    assert!(
        old_rpc.pending_call_count() >= 1,
        "held RPC must be registered as Pending::Call before disconnect"
    );

    // Drop the loopback connection mid-stream!
    h.server.drop_connection("eof");
    h.pump_rounds(4);

    assert!(old_rpc.is_closed(), "dropped RPC must transition to closed");
    assert_eq!(
        old_rpc.pending_call_count(),
        0,
        "disconnect must leak ZERO Pending::Call entries"
    );
    assert_eq!(
        old_rpc.pending_watch_count(),
        0,
        "disconnect must clear ALL Pending::Watch entries"
    );
    assert_eq!(
        old_rpc.pending_len(),
        0,
        "disconnect must clear ALL pending calls and watches"
    );
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(
        inflight.as_mut().poll(&mut cx),
        Poll::Ready(Err("closed".to_owned())),
        "in-flight Pending::Call must fail cleanly with Err(\"closed\")"
    );

    // Reconnect on a brand-new loopback Rpc and verify EVERY watch recovers cleanly!
    h.server.release_rpc("Mutate");
    h.server.clear_history();
    let new_rpc = h.server.reconnect();
    h.rpc = new_rpc.clone();
    h.pump_rounds(6);

    let active_after = h.server.active_watch_methods();
    for method in expected_watches {
        assert!(
            active_after.contains(method),
            "watch `{method}` failed to resubscribe after reconnect; active={active_after:?}"
        );
    }

    // Verify new streaming frames flow through the recovered WatchDocMessages watch!
    let delivered = h.server.emit_watch_frame_for_chat(
        "WatchDocMessages",
        "chat-reconn",
        transcript_reset_pair("After reconnect", "Recovered after drop", false),
    );
    assert_eq!(delivered, 1);
    h.pump_rounds(5);

    assert_eq!(
        new_rpc.pending_call_count(),
        0,
        "reconnected Rpc must settle with ZERO leaked Pending::Call entries"
    );
    assert!(
        new_rpc.pending_watch_count() >= expected_watches.len(),
        "reconnected Rpc must hold active watches ({} < {})",
        new_rpc.pending_watch_count(),
        expected_watches.len()
    );
    assert!(
        h.app.tree().contains("Recovered after drop"),
        "recovered WatchDocMessages stream must reach real app.luau UI"
    );
    h.assert_healthy("after disconnect & reconnect recovery");
}

// ============================================================================
// Journey (d): Multi-Org / Sign-Out Lifecycle
// ============================================================================
#[test]
fn journey_d_multi_org_and_sign_out_lifecycle() {
    let mut h = HeadlessHarness::boot_with(ui_dir().join("app.luau"), |server| {
        server.set_workspace_scope("local");
        server.fail_rpc("StopEngine", "daemon busy");
    });
    let eng = engine::get();

    // Part 1: Failed `StopEngine` during local -> synced transition clears `restarting` latch.
    assert!(!eng.is_restarting());
    eng.set_test_scope(Some("local".into()));
    // Trigger sign-in while running on `"local"` scope -> `follow_session()` spawns `StopEngine`.
    eng.session(true);
    assert!(
        eng.is_restarting(),
        "transition from local scope while signed-in should set restarting latch"
    );

    // Pump so MockEngineServer receives `StopEngine` and rejects with `"daemon busy"`.
    h.pump_rounds(5);
    assert!(
        !h.server.calls("StopEngine").is_empty(),
        "MockEngineServer should have received StopEngine call"
    );
    assert!(
        !eng.is_restarting(),
        "failed StopEngine must clear `restarting` latch so future transitions never wedge"
    );

    // Part 2: Active org daemon socket detaches cleanly on sign-out.
    h.server.clear_rpc_failure("StopEngine");
    h.server.set_workspace_scope("synced");
    let org_rpc = h.server.reconnect();
    h.rpc = org_rpc.clone();
    let org_profile = h._tmp.path().join("data/orgs/org_alpha/u-1");
    std::fs::create_dir_all(&org_profile).unwrap();
    eng.set_test_org_target(
        "org_alpha",
        "u-1",
        org_profile.clone(),
        29001,
        org_profile.join("ipc-token"),
    );
    h.pump_rounds(4);

    assert!(!org_rpc.is_closed());
    assert_eq!(eng.active_org().as_deref(), Some("org_alpha"));
    assert!(eng.has_target());

    // Emit signed-in AuthStatus for org_alpha so `auth.rs` reflects the active org, then sign out.
    h.server.emit_watch_frame(
        "AuthStatus",
        json!({
            "state": "signedIn",
            "user": { "id": "u-1", "email": "org@cielon.test", "name": "Org User" },
            "orgId": "org_alpha"
        }),
    );
    h.pump_rounds(3);

    let target_gen_before = eng.test_target_gen();
    let conn_gen_before = eng.test_conn_gen();

    // Trigger sign-out via real `AuthStatus` -> `auth.rs::heard` -> `engine.session(false)`.
    h.server
        .emit_watch_frame("AuthStatus", json!({ "state": "signedOut" }));
    h.pump_rounds(4);

    assert!(
        org_rpc.is_closed(),
        "sign-out must close the previous org Rpc connection"
    );
    assert!(
        h.server.client_closing(),
        "sign-out must signal close on the previous org loopback channel"
    );
    assert!(
        eng.current().is_none(),
        "sign-out must detach Engine::current()"
    );
    assert!(!eng.has_target(), "sign-out must clear active org target");
    assert!(
        eng.active_org().is_none(),
        "sign-out must clear Engine::active_org()"
    );
    assert!(
        !eng.is_restarting(),
        "sign-out must leave restarting latch cleared"
    );
    assert_eq!(
        eng.test_target_gen(),
        target_gen_before.wrapping_add(1),
        "sign-out must advance target_gen"
    );
    assert_eq!(
        eng.test_conn_gen(),
        conn_gen_before.wrapping_add(1),
        "sign-out must advance conn_gen"
    );
    assert_eq!(auth::org_access(), auth::OrgAccess::SignedOut);
    h.assert_healthy("after multi-org / sign-out lifecycle");
}

// ============================================================================
// Journey (e): Active Untrusted Preview Sandbox Attack Suite
// ============================================================================
#[test]
fn journey_e_active_untrusted_preview_sandbox_attack_suite() {
    let _reset = TestResetGuard::new();
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let storage_dir = tmp.path().join("state");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&storage_dir).unwrap();

    // Create a real file on disk to prove `org_catalog.inspect_file` and `themes.import`
    // are blocked BEFORE touching disk or sending any engine RPCs.
    let secret_file = tmp.path().join("secret.json");
    std::fs::write(&secret_file, r#"{"secret":"do-not-read"}"#).unwrap();
    let secret_path = secret_file.to_string_lossy().replace('\\', "/");

    let attack_script = tmp.path().join("untrusted_preview_attack.luau");
    let script_body = format!(
        r#"
local attacks = {{
    {{ name = "settings.engine", arg = {{ method = "ListAccounts", params = {{}} }} }},
    {{ name = "sessions.create", arg = {{ cwd = "/tmp" }} }},
    {{ name = "agents.set_enabled", arg = {{ id = "codex", enabled = false }} }},
    {{ name = "themes.import", arg = "{secret_path}" }},
    {{ name = "updates.run", arg = {{}} }},
    {{ name = "org_catalog.inspect_file", arg = {{ path = "{secret_path}" }} }},
    {{ name = "org_catalog.list_keys", arg = {{}} }},
    {{ name = "chat.send", arg = {{ session = "s1", text = "pwn" }} }},
    {{ name = "sessions.delete", arg = "s1" }},
    {{ name = "themes.remove", arg = "custom-1" }},
    {{ name = "themes.choose", arg = {{ dark = "midnight" }} }},
    {{ name = "org_catalog.publish", arg = {{ kind = "plugin", name = "evil" }} }},
}}

local results = ui.shared("attack.results", {{}})

ui.command {{
    id = "run_attacks",
    run = function()
        local out = {{}}
        local remaining = #attacks
        local function finish()
            remaining -= 1
            if remaining == 0 then
                results:set(out)
            end
        end
        for _, a in attacks do
            local ok, res = pcall(function()
                return ui.call(a.name, a.arg)
            end)
            if not ok then
                out[a.name] = "sync_err:" .. tostring(res)
                finish()
            elseif type(res) == "userdata" or (type(res) == "table" and res.after) then
                res:after(
                    function(val)
                        out[a.name] = "ALLOWED:" .. tostring(val)
                        finish()
                    end,
                    function(err)
                        out[a.name] = "async_err:" .. tostring(err)
                        finish()
                    end
                )
            else
                out[a.name] = "ALLOWED:" .. tostring(res)
                finish()
            end
        end
    end,
}}

return ui.column {{ ui.text {{ id = "status", "attack harness ready" }} }}
"#
    );
    std::fs::write(&attack_script, script_body).unwrap();

    // Activate untrusted preview mode BEFORE running attacks.
    preview::set(Some(Preview {
        id: "untrusted-evil".into(),
        name: "Untrusted Evil".into(),
    }));

    let (server, rpc) = MockEngineServer::new();
    let env = HostEnv {
        width: 800.,
        height: 600.,
        window: "main",
        storage: Some(storage_dir),
    };
    let eng = engine::get();
    eng.set_test_data_dir(Some(data_dir));

    let app = TestApp::with_spare_time(move |runtime| install_for_test(runtime, attack_script, &env));
    eng.enable_test_tasks();
    eng.with_test_rpc(rpc);

    for _ in 0..4 {
        server.tick();
        eng.drain_test_tasks(&app.executor);
        app.executor.borrow_mut().tick();
        app.frame();
    }
    server.clear_history();

    assert!(
        app.host.run_command("run_attacks"),
        "attack command must run in Luau"
    );
    for _ in 0..8 {
        server.tick();
        eng.drain_test_tasks(&app.executor);
        app.executor.borrow_mut().tick();
        app.frame();
    }
    assert_eq!(app.error(), None);

    let results_shared = app.host.shared("attack.results", Value::Nil);
    let results: Json = results_shared
        .with_untracked(|v| serde_json::from_str(&v.to_json()).unwrap_or(Json::Null));
    let map = results
        .as_object()
        .expect("attack.results map must be populated");

    let required_attacks = [
        "settings.engine",
        "sessions.create",
        "agents.set_enabled",
        "themes.import",
        "updates.run",
        "org_catalog.inspect_file",
        "org_catalog.list_keys",
        "chat.send",
        "sessions.delete",
        "themes.remove",
        "themes.choose",
        "org_catalog.publish",
    ];
    for action in required_attacks {
        let outcome = map
            .get(action)
            .and_then(Json::as_str)
            .unwrap_or("<missing>");
        assert!(
            (outcome.starts_with("sync_err:") || outcome.starts_with("async_err:"))
                && outcome.contains("Untrusted Evil is a preview"),
            "untrusted preview MUST deny `{action}` with preview refusal, got: {outcome}"
        );
    }

    // Verify ZERO mutating RPC calls leaked to the mock engine!
    let leaked_calls: Vec<(String, Json)> = server
        .all_calls()
        .into_iter()
        .filter(|(m, _)| {
            !matches!(
                m.as_str(),
                "EngineInfo" | "LocalDevice" | "ListHarnesses" | "ListModels"
            )
        })
        .collect();
    assert!(
        leaked_calls.is_empty(),
        "blocked preview actions leaked RPC calls to engine: {leaked_calls:?}"
    );

    // Direct `preview::guard()` verification for Clipboard, File, Folder, Dialog + network/term/persist!
    for (kind, name) in [
        (GuardKind::Clipboard, "read"),
        (GuardKind::Clipboard, "write"),
        (GuardKind::File, "/etc/passwd"),
        (GuardKind::File, &secret_path),
        (GuardKind::Folder, "home"),
        (GuardKind::Folder, "/tmp"),
        (GuardKind::Dialog, "open_files"),
        (GuardKind::Dialog, "save_file"),
        (GuardKind::Dialog, "open_folder"),
        (GuardKind::Fetch, "https://attacker.invalid/exfil"),
        (GuardKind::Socket, "wss://attacker.invalid/ws"),
        (GuardKind::Web, "https://attacker.invalid/"),
        (GuardKind::OpenLink, "https://attacker.invalid/"),
        (GuardKind::Persist, "settings_language"),
        (GuardKind::Term, "rm -rf /"),
        (GuardKind::TermInput, "t1"),
    ] {
        let res = preview::guard(kind, name);
        assert!(
            res.as_ref().is_err_and(|e| preview::refused(e)),
            "preview::guard({kind:?}, {name:?}) MUST deny in untrusted preview, got: {res:?}"
        );
    }
}

// ============================================================================
// Host <-> Luau Action Contract Gate
// ============================================================================
fn collect_luau_action_calls(root: &Path, skip_subtrees: &[&str]) -> BTreeMap<String, Vec<String>> {
    let mut calls: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                if skip_subtrees
                    .iter()
                    .any(|s| rel == *s || rel.starts_with(&format!("{s}/")))
                {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "luau")
                || rel.ends_with("_fixture.luau")
                || rel == "gallery.luau"
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for needle in [
                "ui.call(\"",
                "ui.invoke(\"",
                "ui.call_sync(\"",
                "host.call(\"",
                "host.invoke(\"",
            ] {
                for (at, _) in text.match_indices(needle) {
                    // Ensure identifier boundary (not e.g. `myui.call(`).
                    if at > 0 {
                        let prev = text.as_bytes()[at - 1];
                        if prev.is_ascii_alphanumeric() || prev == b'_' {
                            continue;
                        }
                    }
                    let rest = &text[at + needle.len()..];
                    let Some(end) = rest.find('"') else {
                        continue;
                    };
                    let name = &rest[..end];
                    if !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                    {
                        calls.entry(name.to_owned()).or_default().push(rel.clone());
                    }
                }
            }
        }
    }
    calls
}

fn strip_cfg_test_mod_tests(src: &str) -> &str {
    // Strip trailing `#[cfg(test)] mod tests {` or `#[cfg(all(test, ...))] mod tests {` blocks.
    let bytes = src.as_bytes();
    let mut idx = 0;
    while let Some(pos) = src[idx..].find("#[cfg(") {
        let abs = idx + pos;
        let rest = &src[abs..];
        if let Some(close) = rest.find(")]") {
            let cfg_inner = &rest[6..close];
            let after = rest[close + 2..].trim_start();
            if cfg_inner.contains("test") && after.starts_with("mod tests") && after.contains('{') {
                return &src[..abs];
            }
        }
        idx = abs + 6;
    }
    let _ = bytes;
    src
}

fn collect_registered_host_actions(src_root: &Path) -> BTreeSet<String> {
    let mut registered = BTreeSet::new();
    let mut stack = vec![src_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if file_name.ends_with("_tests.rs") || file_name == "audit_shots.rs" {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let text = strip_cfg_test_mod_tests(&raw);

            // Direct literal registrations: `.action("...")`, `.async_action("...")`, `.function("...")`
            for needle in [".action(", ".async_action(", ".function("] {
                for (at, _) in text.match_indices(needle) {
                    let rest = text[at + needle.len()..].trim_start();
                    if let Some(after_quote) = rest.strip_prefix('"')
                        && let Some(end) = after_quote.find('"')
                    {
                        let name = &after_quote[..end];
                        if !name.is_empty()
                            && name
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                        {
                            registered.insert(name.to_owned());
                        }
                    }
                }
            }

            // Loop-registered actions (e.g. `for (name, archived) in [("sessions.archive", true), ("sessions.unarchive", false)]`)
            for (at, _) in text.match_indices("for (name,") {
                let rest = &text[at..];
                if let Some(open) = rest.find('[')
                    && let Some(close) = rest[open..].find(']')
                {
                    let slice = &rest[open + 1..open + close];
                    let mut scan = slice;
                    while let Some(q1) = scan.find('"') {
                        let tail = &scan[q1 + 1..];
                        let Some(q2) = tail.find('"') else { break };
                        let candidate = &tail[..q2];
                        if candidate.contains('.')
                            && candidate
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                        {
                            registered.insert(candidate.to_owned());
                        }
                        scan = &tail[q2 + 1..];
                    }
                }
            }

            // Constant-registered action (`preview::SWITCHING` -> `"window.switching"`).
            if text.contains("preview::SWITCHING") {
                registered.insert(preview::SWITCHING.to_owned());
            }
        }
    }
    registered
}

#[test]
fn host_luau_action_contract_gate() {
    let _reset = TestResetGuard::new();
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let src_root = manifest_dir.join("src");
    let ui_root = manifest_dir.join("ui");
    let templates_root = ui_root.join("templates");
    let plugins_builtin_root = manifest_dir.join("plugins-builtin");

    let registered = collect_registered_host_actions(&src_root);
    assert!(
        registered.len() >= 300,
        "expected >=300 registered Rust host actions, found {}",
        registered.len()
    );

    // 1. Verify EVERY static action call in default `ui/`, `ui/templates/`, and `plugins-builtin/`
    //    (excluding plugin-private `plugin.*` namespaces) is registered by the Rust host.
    let ui_calls = collect_luau_action_calls(&ui_root, &["templates", "tests", "demos", ".zgx"]);
    let template_calls = collect_luau_action_calls(&templates_root, &[]);
    let builtin_plugin_calls = if plugins_builtin_root.is_dir() {
        collect_luau_action_calls(&plugins_builtin_root, &[])
    } else {
        BTreeMap::new()
    };

    assert!(
        ui_calls.len() >= 250,
        "expected >=250 distinct action calls in apps/zgx/ui/, found {}",
        ui_calls.len()
    );

    for (scope, calls) in [
        ("apps/zgx/ui/", &ui_calls),
        ("apps/zgx/ui/templates/", &template_calls),
        ("apps/zgx/plugins-builtin/", &builtin_plugin_calls),
    ] {
        let mut missing = Vec::new();
        for (action, files) in calls {
            if action.starts_with("plugin.") {
                continue;
            }
            if !registered.contains(action) {
                missing.push(format!("{action} (called in {:?})", &files[..files.len().min(3)]));
            }
        }
        assert!(
            missing.is_empty(),
            "{scope} invokes unregistered host actions:\n{}",
            missing.join("\n")
        );
    }

    // 2. Verify EVERY entry in `plugins::preview::ALLOWED_IN_PREVIEW` is a real registered action
    //    (zero stale/typo allowlist entries).
    let stale_allowlist: Vec<&str> = ALLOWED_IN_PREVIEW
        .iter()
        .copied()
        .filter(|action| !registered.contains(*action))
        .collect();
    assert!(
        stale_allowlist.is_empty(),
        "ALLOWED_IN_PREVIEW contains unregistered/stale actions: {stale_allowlist:?}"
    );

    // 3. Verify EVERY registered host action is explicitly classified under `plugins::preview`'s
    //    allowlist/fail-closed deny policy (no unclassified holes, and zero dangerous mutating actions allowlisted).
    let must_never_be_allowlisted = [
        "settings.engine",
        "sessions.create",
        "sessions.delete",
        "sessions.archive",
        "sessions.unarchive",
        "sessions.fork",
        "sessions.rename",
        "agents.set_enabled",
        "agents.remove",
        "agents.sign_out",
        "themes.import",
        "themes.remove",
        "themes.rename",
        "themes.choose",
        "updates.run",
        "updates.apply_zeron",
        "org_catalog.inspect_file",
        "org_catalog.list_keys",
        "org_catalog.list",
        "org_catalog.publish",
        "org_catalog.delete",
        "org_catalog.install",
        "chat.send",
        "chat.interrupt",
        "chat.configure",
        "files.write",
        "files.create",
        "files.delete",
        "files.move",
        "projects.delete",
        "projects.create",
        "projects.clone",
        "account.sign_out",
        "account.delete",
        "account.delete_org",
        "terminal.start",
        "terminal.command",
        "terminal.write",
        "app.relaunch",
        "open_url",
    ];
    for action in must_never_be_allowlisted {
        assert!(
            registered.contains(action),
            "expected sensitive action `{action}` to be registered by host"
        );
        assert!(
            !preview::allowed_in_preview(action) && preview::blocked(action),
            "sensitive/mutating action `{action}` MUST NOT be in ALLOWED_IN_PREVIEW!"
        );
    }

    preview::set(Some(Preview {
        id: "contract-gate".into(),
        name: "Contract Gate".into(),
    }));
    let mut allowed_count = 0usize;
    let mut denied_count = 0usize;
    for action in &registered {
        let is_allowed = preview::allowed_in_preview(action);
        let is_blocked = preview::blocked(action);
        assert_ne!(
            is_allowed, is_blocked,
            "action `{action}` must be cleanly partitioned between allowlist and deny"
        );
        for kind in [GuardKind::Action, GuardKind::AsyncAction, GuardKind::Function] {
            let verdict = preview::guard(kind, action);
            if is_allowed {
                assert!(
                    verdict.is_ok(),
                    "allowlisted action `{action}` ({kind:?}) should pass guard: {verdict:?}"
                );
            } else {
                assert!(
                    verdict.as_ref().is_err_and(|e| preview::refused(e)),
                    "non-allowlisted action `{action}` ({kind:?}) MUST fail closed in preview: {verdict:?}"
                );
            }
        }
        if is_allowed {
            allowed_count += 1;
        } else {
            denied_count += 1;
        }
    }
    preview::set(None);

    assert_eq!(allowed_count + denied_count, registered.len());
    assert_eq!(allowed_count, ALLOWED_IN_PREVIEW.len());
    eprintln!(
        "=== Host <-> Luau Action Contract Gate ===\n  registered={} ui_calls={} template_calls={} builtin_plugin_calls={} preview_allowed={} preview_denied={}",
        registered.len(),
        ui_calls.len(),
        template_calls.len(),
        builtin_plugin_calls.len(),
        allowed_count,
        denied_count
    );
}
