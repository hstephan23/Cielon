mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use support::mock_edge::MockEdge;
use cielon_client::events::{ClientEvent, ClientListener, NullListener};
use cielon_client::{
    BusyPolicy, Client, ClientConfig, ClientError, Credentials, SendRequest,
};
use cielon_doc::RegistryDoc;
use cielon_proto::{
    Chat, ChatConfig, CloudScope, Device, ForkChatResult, ForkOrigin, ForkTarget, HarnessId,
    OrgPolicies, OrgShareRole, PresenceState, SandboxLevel, SessionHostKind, ShareMember,
    ShareRole, ShareSummary, Space, SubscriptionState,
};
use cielon_sync::RegistryClient;

const HOST: &str = "dev-mac";
const CHAT_SHARED: &str = "shared-chat-driver";
const CHAT_PERSONAL: &str = "personal-chat-1";
const SPACE: &str = "space-live";

fn wait_for(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Default)]
struct RecordingListener {
    events: Mutex<Vec<ClientEvent>>,
}

impl ClientListener for RecordingListener {
    fn on_event(&self, event: ClientEvent) {
        self.events.lock().unwrap().push(event);
    }
}

impl RecordingListener {
    fn workspace_events(&self) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, ClientEvent::WorkspaceChanged { .. }))
            .count()
    }

    fn session_events(&self, chat_id: &str) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, ClientEvent::SessionChanged { chat_id: c, .. } if c == chat_id))
            .count()
    }
}

fn phone(edge: &MockEdge, dir: &std::path::Path, listener: Arc<dyn ClientListener>) -> Client {
    let mut config = ClientConfig::new(edge.edge_url(), dir);
    config.device_id = "ios-live".into();
    config.device_name = "Live iPhone".into();
    Client::new(
        config,
        Credentials::Dev {
            user_id: "user-1".into(),
            org_id: "org-1".into(),
        },
        listener,
    )
    .unwrap()
}

fn sample_share(chat_id: &str, role: ShareRole, frozen: bool) -> ShareSummary {
    ShareSummary {
        chat_id: chat_id.to_owned(),
        root_chat_id: chat_id.to_owned(),
        org_id: "org-1".into(),
        owner_user_id: "user-owner".into(),
        host_device_id: "org-cloud-1".into(),
        host_kind: SessionHostKind::OrgCloud,
        space_id: None,
        repo_id: Some("acme/app".into()),
        github_repo: Some("acme/app".into()),
        branch: Some("feat/mp".into()),
        title: "Shared Org Cloud rollout".into(),
        org_role: OrgShareRole::Driver,
        local_terminal_opt_in: false,
        local_write_opt_in: false,
        owner_only_approvals: false,
        frozen,
        archived: false,
        acl_version: if frozen { 2 } else { 1 },
        updated_at: Utc::now().timestamp_millis(),
        role,
        members: vec![
            ShareMember {
                user_id: "user-owner".into(),
                role: ShareRole::Owner,
                invited_by: "user-owner".into(),
                created_at: 1000,
            },
            ShareMember {
                user_id: "user-1".into(),
                role,
                invited_by: "user-owner".into(),
                created_at: 2000,
            },
        ],
        supports_control_grants: false,
        owner_driven_reason: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn org_sync_shared_chats_policies_presence_comments_and_viewer_guard() {
    let edge = MockEdge::start().await;
    let policies = OrgPolicies {
        allow_whole_org_share: true,
        allow_local_host_drivers: false,
        allow_local_vault_leases: false,
        default_local_approval_owner_only: true,
        org_cloud_enabled: true,
        org_cloud_member_monthly_credit_cap: Some(250),
    };
    edge.set_org_policies(policies.clone());
    edge.upsert_org_share(sample_share(CHAT_SHARED, ShareRole::Driver, false));

    let listener = Arc::new(RecordingListener::default());
    let dir = tempfile::tempdir().unwrap();
    let client = phone(&edge, dir.path(), listener.clone());

    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("org shared chats", Duration::from_secs(10), || {
                client.shared_feed_state() == SubscriptionState::Ready
                    && client.shared_chats().len() == 1
            })
        }
    })
    .await
    .unwrap();

    assert_eq!(client.org_policies(), policies);
    let item = &client.shared_chats()[0];
    assert_eq!(item.chat_id, CHAT_SHARED);
    assert_eq!(item.role, ShareRole::Driver);
    assert_eq!(item.host_kind, SessionHostKind::OrgCloud);
    assert!(!item.is_read_only());
    assert!(listener.workspace_events() > 0);
    // Shared chat is NOT in personal RegistryDoc yet still opens cleanly!
    assert!(client.workspace().session(CHAT_SHARED).is_none());

    let session = client.open_session(CHAT_SHARED).unwrap();
    assert_eq!(session.share_role(), ShareRole::Driver);
    assert!(!session.is_read_only());

    let wait_start = Instant::now();
    while edge.chat_sockets(CHAT_SHARED) == 0 {
        assert!(
            wait_start.elapsed() < Duration::from_secs(5),
            "timed out waiting for chat room socket connected"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let before_session_events = listener.session_events(CHAT_SHARED);
    edge.inject_chat_comments(
        CHAT_SHARED,
        vec![cielon_proto::SessionComment {
            seq: 1,
            rev_seq: None,
            id: "seed-c1".into(),
            chat_id: CHAT_SHARED.into(),
            author_user_id: "user-owner".into(),
            body: "Initial note".into(),
            reply_to_message_id: None,
            mentions: Vec::new(),
            created_at: 1000,
            edited_at: None,
            deleted_at: None,
            ..Default::default()
        }],
    );
    edge.inject_chat_presence(
        CHAT_SHARED,
        "user-owner",
        "org-cloud-1",
        PresenceState::Typing,
        Some(ShareRole::Owner),
    );
    tokio::task::spawn_blocking({
        let session = session.clone();
        move || {
            wait_for("presence and initial comments update", Duration::from_secs(5), || {
                !session.presence().is_empty() && !session.comments().is_empty()
            })
        }
    })
    .await
    .unwrap();
    assert_eq!(session.comments()[0].id, "seed-c1");
    assert_eq!(session.presence()[0].user_id, "user-owner");
    assert_eq!(session.presence()[0].state, PresenceState::Typing);

    let posted = session
        .post_comment("Check edge TTL".into(), Some("m1".into()))
        .await
        .unwrap();
    assert_eq!(posted.body, "Check edge TTL");
    tokio::task::spawn_blocking({
        let session = session.clone();
        let comment_id = posted.id.clone();
        move || {
            wait_for("posted comment in snapshot", Duration::from_secs(5), || {
                session
                    .snapshot()
                    .comments
                    .iter()
                    .any(|c| c.id == comment_id && c.body == "Check edge TTL")
            })
        }
    })
    .await
    .unwrap();
    assert!(listener.session_events(CHAT_SHARED) > before_session_events);

    let edited = session
        .edit_comment(posted.id.clone(), "Check JWKS TTL".into())
        .await
        .unwrap();
    assert_eq!(edited.body, "Check JWKS TTL");
    assert_eq!(
        session
            .comments()
            .into_iter()
            .find(|c| c.id == posted.id)
            .unwrap()
            .body,
        "Check JWKS TTL"
    );

    session.delete_comment(posted.id.clone()).await.unwrap();
    assert!(
        session
            .comments()
            .into_iter()
            .find(|c| c.id == posted.id)
            .is_some_and(|c| c.deleted_at.is_some())
    );

    session
        .set_presence(PresenceState::Commenting)
        .await
        .unwrap();

    // Downgrade share to Viewer + frozen -> live open SessionHandle enforces read-only!
    edge.upsert_org_share(sample_share(CHAT_SHARED, ShareRole::Viewer, true));
    tokio::task::spawn_blocking({
        let session = session.clone();
        move || {
            wait_for("viewer freeze propagation", Duration::from_secs(5), || {
                session.is_read_only() && session.is_frozen()
            })
        }
    })
    .await
    .unwrap();
    assert_eq!(session.share_role(), ShareRole::Viewer);
    assert!(session.snapshot().read_only);
    assert!(session.snapshot().frozen);

    let err = session
        .send(SendRequest {
            text: "blocked".into(),
            busy: BusyPolicy::Steer,
            attachments: Vec::new(),
            worktree: None,
        })
        .unwrap_err();
    assert!(matches!(
        err,
        ClientError::HostError(ref msg) if msg.starts_with("read_only")
    ));
    assert!(matches!(
        session.interrupt().unwrap_err(),
        ClientError::HostError(ref msg) if msg.starts_with("read_only")
    ));

    // Member revocation clears shares and sets SubscriptionState::Failed.
    edge.revoke_org_member("user-1", 2);
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("member revocation", Duration::from_secs(5), || {
                client.shared_feed_state() == SubscriptionState::Failed
                    && client.shared_chats().is_empty()
            })
        }
    })
    .await
    .unwrap();
    client.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn org_auth_rejected_clears_shares_and_sets_failed_state() {
    let edge = MockEdge::start().await;
    edge.upsert_org_share(sample_share(CHAT_SHARED, ShareRole::Driver, false));
    let dir = tempfile::tempdir().unwrap();
    let client = phone(&edge, dir.path(), Arc::new(NullListener));

    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("initial share", Duration::from_secs(10), || {
                client.shared_chats().len() == 1
            })
        }
    })
    .await
    .unwrap();

    edge.close_org_forbidden();
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("auth rejected state", Duration::from_secs(10), || {
                client.shared_feed_state() == SubscriptionState::Failed
                    && client.shared_chats().is_empty()
            })
        }
    })
    .await
    .unwrap();
    client.shutdown();
}

struct ForkHostService;

#[async_trait::async_trait]
impl cielon_rpc::RpcService for ForkHostService {
    async fn handle(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> std::result::Result<cielon_rpc::RpcReply, cielon_rpc::RpcError> {
        if method == cielon_rpc::methods::LIST_HARNESSES {
            return Ok(cielon_rpc::RpcReply::Value(serde_json::json!([])));
        }
        if method != cielon_rpc::methods::FORK_CHAT {
            return Err(cielon_rpc::RpcError::UnknownMethod(method.to_owned()));
        }
        let parsed: cielon_proto::ForkChatParams = serde_json::from_value(params)
            .map_err(|e| cielon_rpc::RpcError::BadParams(e.to_string()))?;
        let now = Utc::now();
        let new_chat = Chat {
            id: "forked-chat-99".into(),
            device_id: HOST.into(),
            title: Some("Forked Session".into()),
            archived: false,
            cwd: Some("/Users/dev/live/.worktrees/fork".into()),
            branch: Some("feat/fork".into()),
            checkout_id: None,
            source_context: None,
            config: Some(ChatConfig {
                harness: HarnessId::ClaudeCode,
                model: Some("claude-opus-5".into()),
                reasoning: None,
                unrecognized_reasoning: None,
                model_options: Default::default(),
                sandbox: SandboxLevel::WorkspaceWrite,
                unrecognized_sandbox: None,
                access: Default::default(),
                plan: false,
            }),
            last_message_preview: None,
            last_message_at: Some(now),
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: Some(SPACE.into()),
            last_seen_at: Some(now),
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            api_usage: None,
            kind: Default::default(),
            navigator: None,
            sleep: None,
        };
        let res = ForkChatResult {
            chat_id: new_chat.id.clone(),
            chat: new_chat,
            forked_from: ForkOrigin {
                source_chat_id: parsed.source_chat_id,
                at_message_id: parsed.at_message_id,
                forked_at_ms: now.timestamp_millis(),
                forked_by_user_id: Some("user-1".into()),
                base_head_seq: None,
                base_branch: None,
            },
            copied_messages: 4,
        };
        Ok(cielon_rpc::RpcReply::Value(serde_json::to_value(res).unwrap()))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_fork_chat_relays_fork_rpc_and_registers_personal_chat() {
    let edge = MockEdge::start().await;
    let now = Utc::now();
    let doc = Arc::new(Mutex::new(RegistryDoc::new(HOST)));
    {
        let mut reg = doc.lock().unwrap();
        reg.upsert_device(&Device {
            id: HOST.into(),
            name: "MacBook Pro".into(),
            platform: "macos".into(),
            last_seen_at: Some(now),
            created_at: Some(now),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            cursor_sdk_version: None,
            capabilities: cielon_client::rpc::capability::ALL_QUEUE
                .iter()
                .map(|c| (*c).to_owned())
                .collect(),
        })
        .unwrap();
        reg.upsert_space(&Space {
            id: SPACE.into(),
            device_id: HOST.into(),
            path: "/Users/dev/live".into(),
            name: Some("Live".into()),
            git_detected: true,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            icon: None,
            created_at: now,
        })
        .unwrap();
        reg.upsert_chat(&Chat {
            id: CHAT_PERSONAL.into(),
            device_id: HOST.into(),
            title: Some("Original".into()),
            archived: false,
            cwd: Some("/Users/dev/live".into()),
            branch: Some("main".into()),
            checkout_id: None,
            source_context: None,
            config: None,
            last_message_preview: None,
            last_message_at: Some(now),
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: Some(SPACE.into()),
            last_seen_at: Some(now),
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            api_usage: None,
            kind: Default::default(),
            navigator: None,
            sleep: None,
        })
        .unwrap();
    }
    let host_client = RegistryClient::connect(&edge.registry.url(), doc, HOST)
        .await
        .unwrap();
    host_client.set_presence(now.timestamp_millis());
    let _relay = cielon_rpc::HostRelay::spawn(
        cielon_rpc::HostRelayConfig::new(
            edge.edge_url(),
            HOST,
            Arc::new(cielon_rpc::StaticToken("t".into())),
        ),
        Arc::new(ForkHostService),
        Arc::new(|_| true),
    );
    let dir = tempfile::tempdir().unwrap();
    let client = phone(&edge, dir.path(), Arc::new(NullListener));
    let start = Instant::now();
    while !(edge.relay_host_connected(HOST)
        && client.workspace().device(HOST).is_some_and(|d| d.online)
        && client.workspace().session(CHAT_PERSONAL).is_some())
    {
        assert!(start.elapsed() < Duration::from_secs(10), "host never online");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let c = client.clone();
    let res = cielon_client::runtime::run(async move {
        c.fork_chat(
            CHAT_PERSONAL,
            ForkTarget::LocalSpace {
                space_id: SPACE.into(),
                branch: Some("feat/fork".into()),
                create_worktree: true,
            },
            Some("m2".into()),
        )
        .await
    })
    .await
    .unwrap();
    assert_eq!(res.chat_id, "forked-chat-99");
    assert_eq!(res.copied_messages, 4);
    assert!(client.workspace().session("forked-chat-99").is_some());
    assert!(client.open_session("forked-chat-99").is_ok());

    let c = client.clone();
    let cloud_res = cielon_client::runtime::run(async move {
        c.fork_chat(
            CHAT_PERSONAL,
            ForkTarget::Cloud {
                repo_url: None,
                branch: None,
                scope: CloudScope::Org,
            },
            None,
        )
        .await
    })
    .await
    .unwrap();
    assert_eq!(cloud_res.copied_messages, 4);
    assert!(
        edge.relay_uris()
            .iter()
            .any(|uri| uri.contains("scope=org")),
        "expected Relay LinkCache to connect with org scope, got {:?}",
        edge.relay_uris()
    );
    client.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn org_features_sync_from_hello_and_reset_on_auth_rejection() {
    let edge = MockEdge::start().await;
    let disabled = cielon_proto::OrgFeatures {
        multiplayer: false,
        driving: false,
        org_cloud: false,
        org_catalog: false,
    };
    edge.set_org_features(disabled.clone());

    let dir = tempfile::tempdir().unwrap();
    let client = phone(&edge, dir.path(), Arc::new(NullListener));

    tokio::task::spawn_blocking({
        let client = client.clone();
        let disabled = disabled.clone();
        move || {
            wait_for("org features sync", Duration::from_secs(10), || {
                client.shared_feed_state() == SubscriptionState::Ready
                    && client.org_features() == disabled
            })
        }
    })
    .await
    .unwrap();

    edge.close_org_forbidden();
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("features reset on auth reject", Duration::from_secs(10), || {
                client.shared_feed_state() == SubscriptionState::Failed
                    && client.org_features() == cielon_proto::OrgFeatures::default()
            })
        }
    })
    .await
    .unwrap();
    client.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_comment_snapshot_cannot_rewind_edits_or_deletions() {
    let edge = MockEdge::start().await;
    edge.upsert_org_share(sample_share(CHAT_SHARED, ShareRole::Driver, false));
    let initial = cielon_proto::SessionComment {
        seq: 1,
        rev_seq: None,
        id: "cmt-1".into(),
        chat_id: CHAT_SHARED.into(),
        author_user_id: "user-1".into(),
        body: "Initial body".into(),
        reply_to_message_id: None,
        mentions: Vec::new(),
        created_at: 1_000,
        edited_at: None,
        deleted_at: None,
        ..Default::default()
    };
    edge.inject_chat_comments(CHAT_SHARED, vec![initial.clone()]);

    let dir = tempfile::tempdir().unwrap();
    let client = phone(&edge, dir.path(), Arc::new(NullListener));
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("shared session", Duration::from_secs(10), || {
                client.shared_feed_state() == SubscriptionState::Ready
                    && !client.shared_chats().is_empty()
            })
        }
    })
    .await
    .unwrap();

    let session = client.open_session(CHAT_SHARED).unwrap();
    tokio::task::spawn_blocking({
        let session = session.clone();
        move || {
            wait_for("initial comment", Duration::from_secs(5), || {
                session.comments().iter().any(|c| c.id == "cmt-1")
            })
        }
    })
    .await
    .unwrap();

    let edited = session
        .edit_comment("cmt-1".into(), "Updated body".into())
        .await
        .unwrap();
    let edited_wm = edited.watermark();
    assert!(edited_wm > 1);

    // Delayed WS snapshot with lower head_seq + older body must not overwrite edited state.
    edge.inject_stale_chat_comments_sync(CHAT_SHARED, 1, vec![initial.clone()]);
    let flush_live = cielon_proto::SessionComment {
        seq: edited_wm + 10,
        rev_seq: None,
        id: "cmt-flush-1".into(),
        chat_id: CHAT_SHARED.into(),
        author_user_id: "user-owner".into(),
        body: "flush".into(),
        reply_to_message_id: None,
        mentions: Vec::new(),
        created_at: 2_000,
        edited_at: None,
        deleted_at: None,
        ..Default::default()
    };
    edge.inject_chat_comments(CHAT_SHARED, vec![flush_live]);
    tokio::task::spawn_blocking({
        let session = session.clone();
        move || {
            wait_for("flush comment 1", Duration::from_secs(5), || {
                session.comments().iter().any(|c| c.id == "cmt-flush-1")
            })
        }
    })
    .await
    .unwrap();
    let after_stale_edit = session
        .comments()
        .into_iter()
        .find(|c| c.id == "cmt-1")
        .unwrap();
    assert_eq!(after_stale_edit.body, "Updated body");
    assert!(session.comments_head_seq() >= edited_wm);

    // Direct stale snapshot merge at SessionHandle is also rejected.
    session.merge_comments_snapshot(1, vec![initial.clone()]);
    let still_edited = session
        .comments()
        .into_iter()
        .find(|c| c.id == "cmt-1")
        .unwrap();
    assert_eq!(still_edited.body, "Updated body");

    // Delete comment, then inject delayed un-deleted snapshot (lower & equal watermark).
    session.delete_comment("cmt-1".into()).await.unwrap();
    let deleted_wm = session
        .comments()
        .into_iter()
        .find(|c| c.id == "cmt-1")
        .unwrap()
        .watermark();
    let stale_equal_wm_live = cielon_proto::SessionComment {
        seq: initial.seq,
        rev_seq: Some(deleted_wm),
        id: "cmt-1".into(),
        chat_id: CHAT_SHARED.into(),
        author_user_id: "user-1".into(),
        body: "Resurrected".into(),
        reply_to_message_id: None,
        mentions: Vec::new(),
        created_at: 1_000,
        edited_at: Some(2_500),
        deleted_at: None,
        ..Default::default()
    };
    edge.inject_stale_chat_comments_sync(CHAT_SHARED, 1, vec![initial, stale_equal_wm_live]);
    let flush_live_2 = cielon_proto::SessionComment {
        seq: deleted_wm + 20,
        rev_seq: None,
        id: "cmt-flush-2".into(),
        chat_id: CHAT_SHARED.into(),
        author_user_id: "user-owner".into(),
        body: "flush 2".into(),
        reply_to_message_id: None,
        mentions: Vec::new(),
        created_at: 3_000,
        edited_at: None,
        deleted_at: None,
        ..Default::default()
    };
    edge.inject_chat_comments(CHAT_SHARED, vec![flush_live_2]);
    tokio::task::spawn_blocking({
        let session = session.clone();
        move || {
            wait_for("flush comment 2", Duration::from_secs(5), || {
                session.comments().iter().any(|c| c.id == "cmt-flush-2")
            })
        }
    })
    .await
    .unwrap();
    let after_stale_delete = session
        .comments()
        .into_iter()
        .find(|c| c.id == "cmt-1")
        .unwrap();
    assert!(after_stale_delete.deleted_at.is_some());
    assert_eq!(after_stale_delete.body, "Updated body");
    client.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_share_rollback_and_versioned_tombstone_protection() {
    let edge = MockEdge::start().await;
    let mut initial = sample_share(CHAT_SHARED, ShareRole::Driver, false);
    initial.acl_version = 1;
    edge.upsert_org_share(initial);

    let dir = tempfile::tempdir().unwrap();
    let client = phone(&edge, dir.path(), Arc::new(NullListener));
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("initial share", Duration::from_secs(10), || {
                client.shared_chats().len() == 1
            })
        }
    })
    .await
    .unwrap();

    // Advance share to frozen Viewer at acl_version = 4.
    let mut frozen_v4 = sample_share(CHAT_SHARED, ShareRole::Viewer, true);
    frozen_v4.acl_version = 4;
    edge.upsert_org_share(frozen_v4);
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("frozen v4", Duration::from_secs(5), || {
                client
                    .shared_chats()
                    .iter()
                    .any(|s| s.chat_id == CHAT_SHARED && s.frozen && s.acl_version == 4)
            })
        }
    })
    .await
    .unwrap();

    // Send delayed stale upsert (acl_version = 2, unfrozen Driver) + marker share to flush WS order.
    let mut stale_v2 = sample_share(CHAT_SHARED, ShareRole::Driver, false);
    stale_v2.acl_version = 2;
    edge.send_org_share_upsert_untracked(stale_v2);
    let mut marker = sample_share("share-marker-1", ShareRole::Viewer, false);
    marker.acl_version = 1;
    edge.upsert_org_share(marker);
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("marker 1", Duration::from_secs(5), || {
                client
                    .shared_chats()
                    .iter()
                    .any(|s| s.chat_id == "share-marker-1")
            })
        }
    })
    .await
    .unwrap();
    let current = client
        .shared_chats()
        .into_iter()
        .find(|s| s.chat_id == CHAT_SHARED)
        .unwrap();
    assert!(current.frozen);
    assert_eq!(current.role, ShareRole::Viewer);
    assert_eq!(current.acl_version, 4);

    // Versioned removal at acl_version = 5 blocks stale v5 resurrection.
    edge.remove_org_share_versioned(CHAT_SHARED, 5);
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("share removed", Duration::from_secs(5), || {
                client
                    .shared_chats()
                    .iter()
                    .all(|s| s.chat_id != CHAT_SHARED)
            })
        }
    })
    .await
    .unwrap();

    let mut stale_v5 = sample_share(CHAT_SHARED, ShareRole::Driver, false);
    stale_v5.acl_version = 5;
    edge.send_org_share_upsert_untracked(stale_v5);
    let mut marker2 = sample_share("share-marker-2", ShareRole::Viewer, false);
    marker2.acl_version = 1;
    edge.upsert_org_share(marker2);
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("marker 2", Duration::from_secs(5), || {
                client
                    .shared_chats()
                    .iter()
                    .any(|s| s.chat_id == "share-marker-2")
            })
        }
    })
    .await
    .unwrap();
    assert!(
        client
            .shared_chats()
            .iter()
            .all(|s| s.chat_id != CHAT_SHARED),
        "tombstone must reject <=5 resurrection"
    );

    // Strictly newer v6 re-share restores the chat cleanly.
    let mut reshare_v6 = sample_share(CHAT_SHARED, ShareRole::Driver, false);
    reshare_v6.acl_version = 6;
    edge.upsert_org_share(reshare_v6);
    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("reshared v6", Duration::from_secs(5), || {
                client
                    .shared_chats()
                    .iter()
                    .any(|s| s.chat_id == CHAT_SHARED && s.acl_version == 6 && !s.frozen)
            })
        }
    })
    .await
    .unwrap();
    client.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_and_delete_sync_org_shares_cloud_scopes_and_track_removal_reason() {
    let edge = MockEdge::start().await;

    // Seed an owned local share, an owned child share, a personal-cloud child, and an org-cloud grandchild,
    // plus a teammate share that gets archived and later deleted.
    let mut owned_share = sample_share("owned-root", ShareRole::Owner, false);
    owned_share.owner_user_id = "user-1".into();
    owned_share.host_device_id = HOST.into();
    owned_share.host_kind = SessionHostKind::Local;
    edge.upsert_org_share(owned_share);

    let teammate_share = sample_share("teammate-live", ShareRole::Driver, false);
    edge.upsert_org_share(teammate_share.clone());

    let dir = tempfile::tempdir().unwrap();
    let client = phone(&edge, dir.path(), Arc::new(NullListener));

    // Seed local + cloud descendant tree into the client's registry via a host RegistryClient.
    let now = Utc::now();
    let make_chat = |id: &str, device_id: &str, parent: Option<&str>| Chat {
        id: id.into(),
        device_id: device_id.into(),
        title: Some(id.into()),
        archived: false,
        cwd: None,
        branch: None,
        checkout_id: None,
        source_context: None,
        config: None,
        last_message_preview: None,
        last_message_at: None,
        created_at: now,
        harness_session_id: None,
        harness_session_cwd: None,
        harness_session_harness: None,
        space_id: None,
        last_seen_at: None,
        room_gen: Some(2),
        parent_chat_id: parent.map(str::to_owned),
        child_kind: None,
        sleep: None,
        api_usage: None,
        kind: Default::default(),
        navigator: None,
    };
    let doc = Arc::new(Mutex::new(RegistryDoc::new(HOST)));
    {
        let mut r = doc.lock().unwrap();
        r.upsert_chat(&make_chat("owned-root", HOST, None)).unwrap();
        r.upsert_chat(&make_chat(
            "child-personal-cloud",
            "cloud-p1",
            Some("owned-root"),
        ))
        .unwrap();
        r.upsert_chat(&make_chat(
            "grandchild-org-cloud",
            "org-cloud-o1",
            Some("child-personal-cloud"),
        ))
        .unwrap();
        r.upsert_chat(&make_chat("child-deleted-solo", HOST, Some("owned-root")))
            .unwrap();
    }
    let reg = RegistryClient::connect(&edge.registry.url(), doc, HOST)
        .await
        .unwrap();
    reg.nudge();

    tokio::task::spawn_blocking({
        let client = client.clone();
        move || {
            wait_for("owned & teammate shares + registry chats synced", Duration::from_secs(10), || {
                client.shared_feed_state() == SubscriptionState::Ready
                    && client.shared_chats().iter().any(|s| s.chat_id == "owned-root")
                    && client.shared_chats().iter().any(|s| s.chat_id == "teammate-live")
                    && client.workspace().session("owned-root").is_some()
            })
        }
    })
    .await
    .unwrap();

    // 1. Archiving & unarchiving owned shared chat sends PUT /org/{orgId}/shares/{chatId}.
    client.archive_session("owned-root").unwrap();
    let start = Instant::now();
    while !edge.http_requests().iter().any(|(m, u, b)| {
        m == "PUT" && u == "/org/org-1/shares/owned-root" && b["archived"] == true
    }) {
        assert!(start.elapsed() < Duration::from_secs(5), "PUT archived=true not observed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    client.unarchive_session("owned-root").unwrap();
    let start = Instant::now();
    while !edge.http_requests().iter().any(|(m, u, b)| {
        m == "PUT" && u == "/org/org-1/shares/owned-root" && b["archived"] == false
    }) {
        assert!(start.elapsed() < Duration::from_secs(5), "PUT archived=false not observed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 2. Deleting a child of an owned share sends DELETE /org/org-1/shares/children/{childId}?reason=chat_deleted&purgeRoom=1.
    client.delete_session("child-deleted-solo").unwrap();
    let start = Instant::now();
    while !edge.http_requests().iter().any(|(m, u, _)| {
        m == "DELETE"
            && u == "/org/org-1/shares/children/child-deleted-solo?reason=chat_deleted&purgeRoom=1"
    }) {
        assert!(start.elapsed() < Duration::from_secs(5), "DELETE child share not observed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 3. Deleting owned root cascades to personal cloud child (/cloud/org-1/sessions/...)
    //    AND org cloud grandchild (/org/org-1/cloud/sessions/...) AND deletes root share with purgeRoom=1!
    client.delete_session("owned-root").unwrap();
    let start = Instant::now();
    while {
        let reqs = edge.http_requests();
        !(reqs.iter().any(|(m, u, _)| {
            m == "DELETE"
                && u == "/org/org-1/shares/owned-root?reason=chat_deleted&purgeRoom=1"
        }) && reqs.iter().any(|(m, u, _)| {
            m == "DELETE" && u == "/cloud/org-1/sessions/child-personal-cloud"
        }) && reqs.iter().any(|(m, u, _)| {
            m == "DELETE" && u == "/org/org-1/cloud/sessions/grandchild-org-cloud"
        }))
    } {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "expected root share delete + personal & org cloud deletes, got: {:?}",
            edge.http_requests()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 4. Open teammate share: verify archiving makes it archived & read-only, then 4403 chat_deleted
    //    sets share_removal_reason == Some("chat_deleted").
    let session = client.open_session("teammate-live").unwrap();
    assert!(!session.is_archived());
    assert!(!session.is_read_only());
    assert_eq!(session.share_removal_reason(), None);

    let start = Instant::now();
    while edge.chat_sockets("teammate-live") == 0 {
        assert!(start.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut archived_teammate = teammate_share.clone();
    archived_teammate.archived = true;
    archived_teammate.acl_version = 2;
    edge.upsert_org_share(archived_teammate);
    tokio::task::spawn_blocking({
        let session = session.clone();
        let client = client.clone();
        move || {
            wait_for("teammate share archived", Duration::from_secs(5), || {
                session.is_archived()
                    && session.is_read_only()
                    && client.shared_chats().iter().all(|s| s.chat_id != "teammate-live")
            })
        }
    })
    .await
    .unwrap();

    // Simulate ChatRoom 4403 chat_deleted close on the open session.
    edge.close_chat_with_reason("teammate-live", 4403, "chat_deleted");
    tokio::task::spawn_blocking({
        let session = session.clone();
        move || {
            wait_for("4403 chat_deleted removal reason", Duration::from_secs(5), || {
                session.share_removal_reason().as_deref() == Some("chat_deleted")
            })
        }
    })
    .await
    .unwrap();

    // And OrgRoom share_remove with reason=chat_deleted + childChatIds also propagates.
    edge.remove_org_share_with_reason(
        "teammate-live",
        3,
        "chat_deleted",
        vec!["teammate-child".into()],
    );
    assert_eq!(session.share_removal_reason().as_deref(), Some("chat_deleted"));
    assert!(session.is_read_only());

    reg.shutdown().await;
    client.shutdown();
}
