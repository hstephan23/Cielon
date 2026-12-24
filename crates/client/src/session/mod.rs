mod snapshot;
pub(crate) mod transcript;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use tokio::sync::watch;
use cielon_doc::{
    CommandBasedOn, MessagePart, MessageRole, MessageStatus, QueueDeliveryGate, QueuedMessage,
    SessionCommandEntry, SessionCommandPayload, SessionCommandStatus, SessionDoc,
    SessionMessageEntry,
};
use cielon_sync::attachment_store::{HeldBody, HeldPayload, HeldSend, HeldUpload};
use cielon_proto::{
    ChatIndicator, ContextUsage, RunRequest, SandboxLevel, UserInputAnswer, WorktreeSpec,
};

pub use snapshot::{
    AppendHint, ComposerState, Entry, HostCapabilities, HostInfo, InputRequest, LiveStatus,
    LocalEcho, PendingKind, PendingSend, QueueGate, QueueItem, RoomState, SessionSnapshot,
    SnapshotDelta, TranscriptLoad,
};
use transcript::{Dirty, Tracker};

use crate::attachments;
use crate::client::ClientInner;
use crate::connectivity::{ConnectivityState, SendState, send_state};
use crate::error::{ClientError, Result};
use crate::{lock, now_ms, read, write};

const REFRESH_FRAME: std::time::Duration = std::time::Duration::from_millis(16);
const LOAD_PATIENCE_MS: i64 = 20_000;

impl Drop for SessionCore {
    fn drop(&mut self) {
        self.tasks.cancel();
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BusyPolicy {
    #[default]
    Queue,
    Steer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueAction {
    SendNow,
    Steer,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingAttachment {
    pub name: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SendRequest {
    pub text: String,
    pub attachments: Vec<OutgoingAttachment>,
    pub worktree: Option<WorktreeSpec>,
    pub busy: BusyPolicy,
}

impl SendRequest {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Started { message_id: String },
    Steered { message_id: String },
    Queued { queue_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEditLease {
    pub row_id: String,
    pub lease_id: String,
    pub text: String,
    pub base_text_hash: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueEditStart {
    Acquired(QueueEditLease),
    Locked,
    Missing,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEditAction {
    Commit,
    Cancel,
    Discard,
    Release,
}

impl QueueEditAction {
    fn wire(self) -> &'static str {
        match self {
            QueueEditAction::Commit => "commit",
            QueueEditAction::Cancel => "cancel",
            QueueEditAction::Discard => "discard",
            QueueEditAction::Release => "releaseUnchanged",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueEditFinish {
    Finished,
    Conflict,
    Missing,
    Lost,
    Unavailable,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct CommentCache {
    head_seq: u64,
    comments: HashMap<String, cielon_proto::SessionComment>,
}

impl CommentCache {
    pub(crate) fn head_seq(&self) -> u64 {
        self.head_seq
    }

    pub(crate) fn merge(
        &mut self,
        head_seq: u64,
        incoming: Vec<cielon_proto::SessionComment>,
    ) -> bool {
        let mut changed = false;
        if head_seq > self.head_seq {
            self.head_seq = head_seq;
            changed = true;
        }
        for comment in incoming {
            let watermark = comment.watermark();
            if watermark > self.head_seq {
                self.head_seq = watermark;
                changed = true;
            }
            if let Some(merged) =
                cielon_proto::merge_session_comment(self.comments.get(&comment.id), comment)
            {
                let id = merged.id.clone();
                if self.comments.get(&id) != Some(&merged) {
                    self.comments.insert(id, merged);
                    changed = true;
                }
            }
        }
        changed
    }

    pub(crate) fn list(&self) -> Vec<cielon_proto::SessionComment> {
        let mut comments: Vec<_> = self.comments.values().cloned().collect();
        comments.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        comments
    }
}

struct CoreState {
    tracker: Tracker,
    queue: Vec<QueuedMessage>,
    commands: Vec<SessionCommandEntry>,
    held: Vec<HeldSend>,
    kept: HashMap<String, Vec<String>>,
    context_usage: Option<ContextUsage>,
    mission_board: Option<cielon_proto::MissionBoard>,
    echoes: HashMap<String, Arc<Entry>>,
    setup_placeholder: Option<Arc<Entry>>,
    pending: Vec<PendingSend>,
    grace_started: HashMap<String, i64>,
    queue_actions_pending: HashSet<String>,
    queue_error: Option<String>,
    last_submitted: Option<String>,
    transfer_progress: Option<f64>,
    hydrated: bool,
    comment_cache: CommentCache,
    local_presence_open_door: Option<bool>,
    local_presence_typing_draft: Option<String>,
    transcript_revision: u64,
    composer_revision: u64,
}

pub(crate) struct SessionCore {
    pub(crate) chat_id: String,
    client: Weak<ClientInner>,
    room: Mutex<Option<Arc<crate::live::room::Room>>>,
    initial_cursor: u64,
    journaled: std::sync::atomic::AtomicI64,
    attached_at_ms: std::sync::atomic::AtomicI64,
    refresh_wake: Arc<tokio::sync::Notify>,
    tasks: tokio_util::sync::CancellationToken,
    doc: Arc<SessionDoc>,
    write_gate: Mutex<()>,
    dirty: Arc<Mutex<Dirty>>,
    _subscription: loro::Subscription,
    state: Mutex<CoreState>,
    transcript_tx: watch::Sender<Arc<SessionSnapshot>>,
    composer: RwLock<Arc<ComposerState>>,
    recompute_gate: Mutex<()>,
    view_attached: AtomicBool,
    touched_ms: std::sync::atomic::AtomicI64,
}

impl SessionCore {
    pub(crate) fn new(
        chat_id: &str,
        client: &Arc<ClientInner>,
        doc: SessionDoc,
        cursor: u64,
    ) -> Arc<Self> {
        let doc = Arc::new(doc);
        let dirty = Arc::new(Mutex::new(Dirty::all()));
        let sink = dirty.clone();
        let subscription = doc.doc().subscribe_root(Arc::new(move |event| {
            lock(&sink).observe(&event);
        }));
        let (transcript_tx, _) = watch::channel(Arc::new(SessionSnapshot {
            chat_id: chat_id.to_owned(),
            ..Default::default()
        }));
        let composer = Arc::new(empty_composer(chat_id));
        let refresh_wake = Arc::new(tokio::sync::Notify::new());
        let tasks = client.cancel.child_token();
        let core = Arc::new(Self {
            chat_id: chat_id.to_owned(),
            client: Arc::downgrade(client),
            room: Mutex::new(None),
            initial_cursor: cursor,
            journaled: std::sync::atomic::AtomicI64::new(0),
            attached_at_ms: std::sync::atomic::AtomicI64::new(0),
            refresh_wake: refresh_wake.clone(),
            tasks: tasks.clone(),
            doc,
            write_gate: Mutex::new(()),
            dirty,
            _subscription: subscription,
            state: Mutex::new(CoreState {
                tracker: Tracker::new(),
                queue: Vec::new(),
                commands: Vec::new(),
                held: client
                    .live()
                    .and_then(|live| live.store.held_sends_for(chat_id).ok())
                    .unwrap_or_default(),
                kept: client
                    .live()
                    .map(|live| live.escorts.kept_for_chat(chat_id))
                    .unwrap_or_default()
                    .into_iter()
                    .fold(HashMap::new(), |mut kept, (message, upload)| {
                        kept.entry(message).or_insert_with(Vec::new).push(upload);
                        kept
                    }),
                context_usage: None,
                mission_board: None,
                echoes: HashMap::new(),
                setup_placeholder: None,
                pending: Vec::new(),
                grace_started: HashMap::new(),
                queue_actions_pending: HashSet::new(),
                queue_error: None,
                last_submitted: None,
                transfer_progress: None,
                hydrated: false,
                comment_cache: CommentCache::default(),
                local_presence_open_door: None,
                local_presence_typing_draft: None,
                transcript_revision: 0,
                composer_revision: 0,
            }),
            transcript_tx,
            composer: RwLock::new(composer),
            recompute_gate: Mutex::new(()),
            view_attached: AtomicBool::new(false),
            touched_ms: std::sync::atomic::AtomicI64::new(now_ms()),
        });
        let weak = Arc::downgrade(&core);
        client.runtime.spawn(async move {
            loop {
                tokio::select! {
                    _ = tasks.cancelled() => return,
                    _ = refresh_wake.notified() => {}
                }
                let Some(core) = weak.upgrade() else { return };
                core.refresh();
                drop(core);
                tokio::time::sleep(REFRESH_FRAME).await;
            }
        });
        core
    }

    pub(crate) fn schedule_refresh(&self) {
        self.refresh_wake.notify_one();
    }

    pub(crate) fn room(&self) -> Option<Arc<crate::live::room::Room>> {
        lock(&self.room).clone()
    }

    pub(crate) fn close_room(&self) {
        let room = lock(&self.room).take();
        drop(room);
    }

    pub(crate) fn ensure_room_if_client(self: &Arc<Self>, client: &Arc<ClientInner>) {
        if lock(&self.room).is_none() && client.resolve_chat_meta(&self.chat_id).is_some() {
            self.ensure_room(client);
        }
    }

    pub(crate) fn ensure_room(self: &Arc<Self>, client: &Arc<ClientInner>) {
        let Some(live) = client.live() else { return };
        if lock(&self.room).is_some() {
            return;
        }
        let Some(meta) = client.resolve_chat_meta(&self.chat_id) else {
            return;
        };
        if meta.room_gen < 2 {
            let newly = !std::mem::replace(&mut lock(&self.state).hydrated, true);
            if newly {
                self.schedule_refresh();
            }
            return;
        }
        let core = Arc::downgrade(self);
        let on_applied: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(core) = core.upgrade() {
                if core
                    .room()
                    .is_some_and(|r| r.status.caught_up.load(Ordering::Acquire))
                {
                    let newly = {
                        let mut st = lock(&core.state);
                        !std::mem::replace(&mut st.hydrated, true)
                    };
                    if newly {
                        tracing::debug!(chat = %core.chat_id, "session hydrated from the room");
                    }
                }
                core.schedule_refresh();
            }
        });
        let weak_client = Arc::downgrade(client);
        let status_core = Arc::downgrade(self);
        let on_status: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(client) = weak_client.upgrade() {
                client.recompute_connectivity();
                if let Some(core) = status_core.upgrade() {
                    core.recompute_composer(&client);
                }
            }
        });
        let mp_core = Arc::downgrade(self);
        let on_multiplayer: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(core) = mp_core.upgrade() {
                core.schedule_refresh();
            }
        });
        let room = crate::live::room::Room::start(
            &self.doc,
            &self.chat_id,
            self.initial_cursor,
            crate::live::room::RoomDeps {
                bearer: crate::live::LiveBackend::bearer(client),
                edge: live.edge.clone(),
                device_id: client.config.device_id.clone(),
                store: live.store.clone(),
                on_applied,
                on_status,
                on_multiplayer,
                cancel: client.cancel.clone(),
                relay_layer: client.config.relay_layer,
                route: self.relay_route(client, &meta),
                journaled: self.journaled.load(Ordering::Acquire),
                path: client.path_gate(),
                runtime: client.runtime.clone(),
                sync_env: client.sync_env.clone(),
            },
        );
        let mut slot = lock(&self.room);
        if slot.is_none() {
            *slot = Some(room);
        }
    }

    pub(crate) fn set_journaled(&self, ordinal: i64) {
        self.journaled.store(ordinal, Ordering::Release);
    }

    fn relay_route(
        &self,
        client: &Arc<ClientInner>,
        meta: &crate::client::ResolvedChatMeta,
    ) -> crate::live::room::RelayRoute {
        use cielon_proto::relay_gen::CHAT_RELAY_CAPABILITY;
        let workspace = client.workspace.snapshot();
        let device = workspace.device(&meta.device_id);
        let host_online = device.is_some_and(|d| d.online);
        let on_screen = self.view_attached();
        crate::live::room::RelayRoute {
            generation: meta.room_gen,
            host: meta.device_id.clone(),
            host_reads_queue: !meta.teammate_share
                && device
                    .is_some_and(|d| d.capabilities.iter().any(|c| c == CHAT_RELAY_CAPABILITY)),
            on_screen,
            host_online,
            teammate_share: meta.teammate_share,
        }
    }

    pub(crate) fn refresh_relay(&self, client: &Arc<ClientInner>) {
        let Some(room) = self.room() else { return };
        let Some(meta) = client.resolve_chat_meta(&self.chat_id) else {
            return;
        };
        room.set_route(&self.relay_route(client, &meta));
    }

    pub(crate) fn flush(&self) {
        if let Some(room) = self.room() {
            room.flush();
        }
    }

    pub(crate) fn doc(&self) -> &Arc<SessionDoc> {
        &self.doc
    }

    fn client(&self) -> Result<Arc<ClientInner>> {
        self.client.upgrade().ok_or(ClientError::Closed)
    }

    pub(crate) fn set_hydrated(&self) {
        lock(&self.state).hydrated = true;
    }

    pub(crate) fn write<R>(
        &self,
        f: impl FnOnce(&SessionDoc) -> std::result::Result<R, cielon_doc::DocError>,
    ) -> Result<R> {
        let result = {
            let _gate = lock(&self.write_gate);
            let client = self.client()?;
            if let Some(live) = client.live() {
                live.persist_registry(&client)?;
            }
            let result = f(&self.doc)?;
            if let Some(live) = client.live() {
                live.store
                    .schedule_sync_job(&self.chat_id, crate::live::delivery::JOB)
                    .map_err(|err| ClientError::Storage(err.to_string()))?;
                live.delivery_wake.notify_one();
            }
            result
        };
        self.refresh();
        Ok(result)
    }

    pub(crate) fn snapshot(&self) -> Arc<SessionSnapshot> {
        self.transcript_tx.borrow().clone()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<SessionSnapshot>> {
        self.transcript_tx.subscribe()
    }

    pub(crate) fn composer(&self) -> Arc<ComposerState> {
        read(&self.composer).clone()
    }

    pub(crate) fn send_state(&self) -> Option<SendState> {
        oldest_state(&lock(&self.state).pending)
    }

    pub(crate) fn oldest_pending_send_ms(&self) -> Option<i64> {
        lock(&self.state).pending.iter().map(|p| p.sent_at_ms).min()
    }

    pub(crate) fn has_pending_sends(&self) -> bool {
        !lock(&self.state).pending.is_empty()
            || self.room().is_some_and(|room| room.has_pending_pushes())
    }

    pub(crate) fn refresh(&self) {
        let Ok(client) = self.client() else { return };
        let dirty = std::mem::take(&mut *lock(&self.dirty));
        let now = now_ms();
        let degraded = client.chat_delivery_degraded(&self.chat_id);
        let workspace = client.workspace.snapshot();
        let (indicator_working, working_since_ms) = workspace
            .session(&self.chat_id)
            .map_or((false, None), |row| {
                (
                    row.host_indicator == ChatIndicator::Working,
                    row.working_since_ms,
                )
            });
        let machine = workspace
            .session(&self.chat_id)
            .filter(|row| cielon_proto::is_cloud_device(&row.device_id, ""))
            .map_or(MachineWait::Up, |row| {
                if client.cloud_machine_updating(&row.device_id) {
                    MachineWait::Updating
                } else if client.cloud_machine_slow(&row.device_id) {
                    MachineWait::Slow
                } else if !workspace.device(&row.device_id).is_some_and(|d| d.online) {
                    MachineWait::Booting
                } else {
                    MachineWait::Up
                }
            });
        let cloud_booting = machine == MachineWait::Booting;
        let restored_at_ms = workspace
            .session(&self.chat_id)
            .filter(|row| cielon_proto::is_cloud_device(&row.device_id, ""))
            .and_then(|row| client.cloud_store_restored(&row.device_id, now));
        drop(workspace);
        let meta = client.resolve_chat_meta(&self.chat_id);
        let share_role = meta
            .as_ref()
            .map_or(cielon_proto::ShareRole::Owner, |m| m.share_role);
        let frozen = meta.as_ref().is_some_and(|m| m.frozen);
        let archived = meta.as_ref().is_some_and(|m| m.archived);
        let share_removal_reason = combine_removal_reasons(
            client.share_removal_reason(&self.chat_id),
            self.room().and_then(|r| r.removal_reason()),
        );
        let read_only = share_removal_reason.is_some()
            || meta
                .as_ref()
                .is_some_and(crate::client::ResolvedChatMeta::is_read_only);
        let host_kind = meta
            .as_ref()
            .map_or(cielon_proto::SessionHostKind::Unknown, |m| m.host_kind);
        enum CommentSource {
            Room {
                head_seq: u64,
                comments: Vec<cielon_proto::SessionComment>,
            },
            Demo(Vec<cielon_proto::SessionComment>),
            CachedOnly,
        }
        let (mut presence, comment_source, comments_state) = if let Some(room) = self.room() {
            let (head_seq, comments) = room.comments_snapshot();
            (
                room.presence_snapshot(),
                CommentSource::Room { head_seq, comments },
                room.comments_state(),
            )
        } else if let Some(demo) = client.demo() {
            let (presence, comments, comments_state) = demo.multiplayer_state_for(&self.chat_id);
            (presence, CommentSource::Demo(comments), comments_state)
        } else {
            (
                Vec::new(),
                CommentSource::CachedOnly,
                if client.live().is_some() {
                    cielon_proto::SubscriptionState::Loading
                } else {
                    cielon_proto::SubscriptionState::Ready
                },
            )
        };
        let mut transcript_event = None;
        let send_before;
        let send_after;
        let mut ran_uploads: Vec<String> = Vec::new();
        {
            let mut st = lock(&self.state);
            apply_local_presence_overlay(
                &mut presence,
                client.credentials.user_id(),
                &client.config.device_id,
                st.local_presence_open_door,
                st.local_presence_typing_draft.as_deref(),
            );
            let comments = match comment_source {
                CommentSource::Room { head_seq, comments } => {
                    st.comment_cache.merge(head_seq, comments);
                    st.comment_cache.list()
                }
                CommentSource::Demo(comments) => comments,
                CommentSource::CachedOnly => st.comment_cache.list(),
            };
            send_before = oldest_state(&st.pending);
            let change = st.tracker.refresh(self.doc.doc(), &dirty);
            if dirty.queue {
                st.queue = self.doc.read_queue().unwrap_or_default();
            }
            if dirty.commands {
                st.commands = self.doc.read_commands().unwrap_or_default();
            }
            if dirty.meta {
                st.context_usage = self.doc.context_usage();
                st.mission_board = self.doc.mission_board();
            }
            let held = matches!(machine, MachineWait::Updating | MachineWait::Slow);
            let echoes_changed =
                derive_pending(&mut st, &client.config.device_id, degraded, held, now);
            if !st.kept.is_empty() {
                let ran: Vec<String> = st
                    .kept
                    .keys()
                    .filter(|message| st.tracker.contains_id(message))
                    .cloned()
                    .collect();
                for message in ran {
                    ran_uploads.extend(st.kept.remove(&message).unwrap_or_default());
                }
            }
            send_after = oldest_state(&st.pending);
            let previous = self.snapshot();
            let streaming = st
                .tracker
                .entries()
                .last()
                .is_some_and(|e| e.is_streaming());
            let live = LiveFlags {
                working: (indicator_working || streaming) && !degraded,
                working_since_ms,
                cloud_booting,
                restored_at_ms,
                share_role,
                read_only,
                frozen,
                archived,
                share_removal_reason,
                host_kind,
                presence,
                comments,
                comments_state,
            };
            let placeholder_changed = refresh_setup_placeholder(&mut st, machine);
            let live_changed = previous.working != live.working
                || previous.working_since_ms != live.working_since_ms
                || previous.hydrated != st.hydrated
                || previous.restored_at_ms != live.restored_at_ms
                || previous.share_role != live.share_role
                || previous.read_only != live.read_only
                || previous.frozen != live.frozen
                || previous.archived != live.archived
                || previous.share_removal_reason != live.share_removal_reason
                || previous.host_kind != live.host_kind
                || previous.presence != live.presence
                || previous.comments != live.comments
                || previous.comments_state != live.comments_state
                || placeholder_changed;
            if change.is_some()
                || echoes_changed
                || dirty.meta
                || live_changed
                || st.transcript_revision == 0
            {
                st.transcript_revision += 1;
                let snapshot = build_snapshot(&self.chat_id, &st, change, live, &previous);
                transcript_event = Some(snapshot.revision);
                self.transcript_tx.send_replace(Arc::new(snapshot));
            }
        }
        if let Some(revision) = transcript_event {
            client.events.session(&self.chat_id, revision);
        }
        if let Some(live) = client.live() {
            for upload_id in ran_uploads {
                live.escorts.remove_stored(&upload_id);
            }
        }
        self.recompute_composer(&client);
        if send_before != send_after {
            client.recompute_workspace();
        }
    }

    pub(crate) fn recompute_composer(&self, client: &Arc<ClientInner>) {
        let _gate = lock(&self.recompute_gate);
        let workspace = client.workspace.snapshot();
        let row = workspace.session(&self.chat_id).cloned();
        let meta = client.resolve_chat_meta(&self.chat_id);
        let read_only = meta
            .as_ref()
            .is_some_and(crate::client::ResolvedChatMeta::is_read_only);
        let snapshot = self.snapshot();
        let degraded = client.chat_delivery_degraded(&self.chat_id);
        let room = client.room_state(&self.chat_id);
        let mut st = lock(&self.state);
        let host_id = row
            .as_ref()
            .map(|r| r.device_id.clone())
            .or_else(|| meta.as_ref().map(|m| m.device_id.clone()))
            .unwrap_or_default();
        let device = workspace.device(&host_id);
        let capabilities =
            client.host_capabilities(&host_id, row.as_ref().and_then(|r| r.harness.as_deref()));
        let indicator = row.as_ref().map_or(ChatIndicator::Idle, |r| r.indicator);
        let host_indicator = row
            .as_ref()
            .map_or(ChatIndicator::Idle, |r| r.host_indicator);
        let busy = matches!(
            host_indicator,
            ChatIndicator::Working | ChatIndicator::AwaitingInput
        );
        let turn_running = host_indicator == ChatIndicator::Working || snapshot.streaming;
        let transcript_load =
            self.transcript_load(client, &snapshot, row.as_deref(), meta.as_ref(), device);
        let mut next = ComposerState {
            chat_id: self.chat_id.clone(),
            revision: 0,
            title: row
                .as_ref()
                .map(|r| r.title.clone())
                .or_else(|| meta.as_ref().and_then(|m| m.title.clone()))
                .unwrap_or_else(|| "New session".into()),
            host: HostInfo {
                device_id: host_id.clone(),
                name: device.map(|d| d.name.clone()),
                online: device.is_some_and(|d| d.online),
                capabilities,
            },
            live: LiveStatus {
                indicator,
                turn_running,
                working_since_ms: row.as_ref().and_then(|r| r.working_since_ms),
                streaming: snapshot.streaming,
                can_interrupt: (busy || host_indicator == ChatIndicator::Waiting || snapshot.streaming)
                    && !degraded
                    && !read_only,
            },
            queue: st
                .queue
                .iter()
                .map(|item| queue_item(item, &client.config.device_id, &st.queue_actions_pending))
                .collect(),
            pending_sends: st.pending.clone(),
            send_state: oldest_state(&st.pending),
            delivery_degraded: degraded,
            room,
            transfer_progress: st.transfer_progress,
            open_input: open_input(st.tracker.entries()),
            queue_error: st.queue_error.clone(),
            last_submitted_message_id: st.last_submitted.clone(),
            context_usage: st.context_usage,
            transcript_load,
        };
        let current = self.composer();
        next.revision = current.revision;
        if *current == next {
            return;
        }
        st.composer_revision += 1;
        next.revision = st.composer_revision;
        drop(st);
        let revision = next.revision;
        *write(&self.composer) = Arc::new(next);
        client.events.composer(&self.chat_id, revision);
    }

    fn transcript_load(
        &self,
        client: &Arc<ClientInner>,
        snapshot: &SessionSnapshot,
        row: Option<&crate::workspace::SessionRow>,
        meta: Option<&crate::client::ResolvedChatMeta>,
        device: Option<&crate::workspace::DeviceView>,
    ) -> TranscriptLoad {
        if client.is_demo() || !snapshot.entries.is_empty() {
            return TranscriptLoad::Ready;
        }
        let attached_at = self.attached_at_ms.load(Ordering::Acquire);
        let room = self.room();
        let base_generation = row.map_or_else(|| meta.map_or(1, |m| m.room_gen), |r| r.room_gen);
        let generation = if room.as_ref().is_some_and(|room| room.relayed()) {
            base_generation.max(cielon_proto::relay_gen::RELAY_ROOM_GEN)
        } else {
            base_generation
        };
        let host_online = if meta.is_some_and(|m| m.teammate_share) && device.is_none() {
            true
        } else {
            device.is_some_and(|d| d.online)
        };
        snapshot::transcript_load(snapshot::LoadInputs {
            has_content: false,
            has_messages: meta.is_some_and(|m| m.has_messages),
            network: client.network_online()
                && client.connectivity().state != ConnectivityState::Offline,
            generation,
            room_answered: room.is_some_and(|room| room.answered()),
            host_online,
            waited_too_long: self.view_attached()
                && attached_at > 0
                && now_ms() - attached_at >= LOAD_PATIENCE_MS,
        })
    }

    fn update_state(&self, f: impl FnOnce(&mut CoreState)) {
        f(&mut lock(&self.state));
        if let Ok(client) = self.client() {
            self.recompute_composer(&client);
        }
    }

    #[allow(dead_code)]
    pub(crate) fn set_transfer_progress(&self, progress: Option<f64>) {
        self.update_state(|st| st.transfer_progress = progress);
    }

    fn last_entry_id(&self) -> Option<String> {
        self.snapshot()
            .entries
            .get(..self.snapshot().transcript_len)
            .and_then(|e| e.last())
            .map(|e| e.id.clone())
    }

    fn queue_command(&self, device_id: &str, payload: SessionCommandPayload) -> Result<String> {
        self.queue_command_as(crate::new_id(), device_id, payload)
    }

    fn queue_command_as(
        &self,
        id: String,
        device_id: &str,
        payload: SessionCommandPayload,
    ) -> Result<String> {
        let now = now_ms();
        let client_ref = self.client().ok();
        let cloud = client_ref
            .as_ref()
            .and_then(|client| client.resolve_chat_meta(&self.chat_id))
            .is_some_and(|meta| cielon_proto::is_cloud_device(&meta.device_id, ""));
        let entry = SessionCommandEntry {
            id,
            payload,
            issued_by: device_id.to_owned(),
            issued_at: now,
            based_on: self.last_entry_id().map(|turn_id| CommandBasedOn {
                turn_id: Some(turn_id),
                frontier: None,
            }),
            expires_at: Some(now + cielon_doc::command_ttl_ms(cloud)),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let id = entry.id.clone();
        let command_kind = match &entry.payload {
            SessionCommandPayload::Run { .. } => cielon_proto::CommandAuthorKind::Run,
            SessionCommandPayload::Steer { .. } => cielon_proto::CommandAuthorKind::Steer,
            SessionCommandPayload::PostMessage { .. } => cielon_proto::CommandAuthorKind::HumanOnly,
            SessionCommandPayload::Interrupt {} | SessionCommandPayload::RespondInput { .. } => {
                cielon_proto::CommandAuthorKind::Other
            }
        };
        self.write(|doc| doc.queue_command(&entry))?;
        if let Some(client) = client_ref
            && client.is_shared_chat(&self.chat_id)
            && let Some(room) = self.room()
        {
            room.send_driver_cmd(&id, Some(command_kind));
        }
        Ok(id)
    }

    pub(crate) fn release_held(&self, send: &HeldSend, device_id: &str) -> Result<()> {
        match &send.payload.body {
            HeldBody::Command { payload } => {
                let present = self
                    .doc
                    .read_commands()
                    .is_ok_and(|commands| commands.iter().any(|c| c.id == send.id));
                if !present {
                    self.queue_command_as(send.id.clone(), device_id, payload.clone())?;
                }
            }
            HeldBody::Row { item } => {
                let present = self
                    .doc
                    .read_queue()
                    .is_ok_and(|queue| queue.iter().any(|q| q.id == item.id));
                if !present {
                    let mut item = item.clone();
                    item.issued_at = now_ms();
                    self.write(|doc| doc.push_queued(&item))?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn reload_held(&self) {
        let Ok(client) = self.client() else { return };
        let held = client
            .live()
            .and_then(|live| live.store.held_sends_for(&self.chat_id).ok())
            .unwrap_or_default();
        lock(&self.state).held = held;
        self.refresh();
    }

    pub(crate) fn view_attached(&self) -> bool {
        self.view_attached.load(Ordering::Acquire)
    }

    pub(crate) fn touch(&self) {
        self.touched_ms.store(now_ms(), Ordering::Release);
    }

    pub(crate) fn touched_ms(&self) -> i64 {
        self.touched_ms.load(Ordering::Acquire)
    }
}

fn combine_removal_reasons(a: Option<String>, b: Option<String>) -> Option<String> {
    if a.as_deref() == Some("chat_deleted") || b.as_deref() == Some("chat_deleted") {
        return Some("chat_deleted".to_owned());
    }
    a.or(b)
}

fn empty_composer(chat_id: &str) -> ComposerState {
    ComposerState {
        chat_id: chat_id.to_owned(),
        revision: 0,
        title: "New session".into(),
        host: HostInfo {
            device_id: String::new(),
            name: None,
            online: false,
            capabilities: HostCapabilities::default(),
        },
        live: LiveStatus {
            indicator: ChatIndicator::Idle,
            turn_running: false,
            working_since_ms: None,
            streaming: false,
            can_interrupt: false,
        },
        queue: Vec::new(),
        pending_sends: Vec::new(),
        send_state: None,
        delivery_degraded: false,
        room: RoomState::default(),
        transfer_progress: None,
        open_input: None,
        queue_error: None,
        last_submitted_message_id: None,
        context_usage: None,
        transcript_load: TranscriptLoad::Ready,
    }
}

fn oldest_state(pending: &[PendingSend]) -> Option<SendState> {
    pending.iter().min_by_key(|p| p.sent_at_ms).map(|oldest| {
        if pending.iter().any(|p| p.state == SendState::Failed) {
            SendState::Failed
        } else {
            oldest.state
        }
    })
}

fn queue_item(item: &QueuedMessage, device_id: &str, pending: &HashSet<String>) -> QueueItem {
    QueueItem {
        id: item.id.clone(),
        text: item.text.clone(),
        visible_text: attachments::queue_visible_text(&item.text, &item.attachments),
        attachments: item.attachments.clone(),
        hold_for_turn_end: item.hold_for_turn_end,
        issued_by: item.issued_by.clone(),
        from_this_device: item.issued_by == device_id,
        issued_at_ms: item.issued_at,
        edited_at_ms: item.edited_at,
        gate: item.delivery_gate.as_ref().map(|gate| match gate {
            QueueDeliveryGate::Editing {
                owner_device_id,
                expires_at_ms,
                ..
            } => QueueGate::Editing {
                owner_device_id: owner_device_id.clone(),
                expires_at_ms: *expires_at_ms,
                mine: owner_device_id == device_id,
            },
            QueueDeliveryGate::ReviewRequired {
                owner_device_id, ..
            } => QueueGate::ReviewRequired {
                owner_device_id: owner_device_id.clone(),
            },
        }),
        action_pending: pending.contains(&item.id),
    }
}

fn open_input(entries: &[Arc<Entry>]) -> Option<InputRequest> {
    for entry in entries.iter().rev() {
        for part in entry.message.parts.iter().rev() {
            if let MessagePart::Input {
                request_id,
                questions,
                resolved: false,
                ..
            } = part
                && !questions.is_empty()
            {
                return Some(InputRequest {
                    entry_id: entry.id.clone(),
                    request_id: request_id.clone(),
                    questions: questions.clone(),
                });
            }
        }
    }
    None
}

fn command_uploads(payload: &SessionCommandPayload) -> Vec<String> {
    let refs: Vec<String> = match payload {
        SessionCommandPayload::Run { request, .. } => request.attachments.clone(),
        SessionCommandPayload::Steer { prompt, .. } => attachments::parse_user_message(prompt)
            .images
            .into_iter()
            .map(|image| image.path)
            .collect(),
        SessionCommandPayload::PostMessage { text, .. } => attachments::parse_user_message(text)
            .images
            .into_iter()
            .map(|image| image.path)
            .collect(),
        _ => Vec::new(),
    };
    refs.iter()
        .filter_map(|r| attachments::parse_pending_ref(r))
        .map(|(upload_id, _)| upload_id.to_owned())
        .collect()
}

fn derive_pending(
    st: &mut CoreState,
    device_id: &str,
    degraded: bool,
    held: bool,
    now: i64,
) -> bool {
    struct Attempt {
        text: String,
        kind: PendingKind,
        first_issued: i64,
        live: bool,
        dead: bool,
    }
    let mut order: Vec<String> = Vec::new();
    let mut attempts: HashMap<String, Attempt> = HashMap::new();
    for command in &st.commands {
        if command.issued_by != device_id {
            continue;
        }
        let (message_id, text, kind) = match &command.payload {
            SessionCommandPayload::Run {
                request,
                message_id,
            } => (message_id, &request.prompt, PendingKind::Run),
            SessionCommandPayload::Steer {
                prompt,
                message_id: Some(message_id),
            } => (message_id, prompt, PendingKind::Steer),
            SessionCommandPayload::PostMessage {
                text, message_id, ..
            } => (message_id, text, PendingKind::Steer),
            _ => continue,
        };
        if st.tracker.contains_id(message_id) {
            continue;
        }
        let expired = now >= command.effective_expiry();
        let (live, dead) = match command.status {
            SessionCommandStatus::Pending => (!expired, expired),
            SessionCommandStatus::Applied => (true, false),
            SessionCommandStatus::Rejected
            | SessionCommandStatus::Expired
            | SessionCommandStatus::Superseded => (false, true),
            SessionCommandStatus::Cancelled => continue,
        };
        let attempt = attempts.entry(message_id.clone()).or_insert_with(|| {
            order.push(message_id.clone());
            Attempt {
                text: text.clone(),
                kind,
                first_issued: command.issued_at,
                live: false,
                dead: false,
            }
        });
        attempt.live |= live;
        attempt.dead |= dead;
    }
    let mut next = Vec::with_capacity(order.len() + st.held.len());
    for message_id in order {
        let attempt = &attempts[&message_id];
        if degraded && attempt.live {
            st.grace_started.insert(message_id.clone(), now);
        }
        let started = st
            .grace_started
            .get(&message_id)
            .copied()
            .unwrap_or(attempt.first_issued);
        let parsed = attachments::parse_user_message(&attempt.text);
        let dead = attempt.dead && !attempt.live;
        let mut state = send_state(started, degraded, dead, now);
        if held && !dead && state == SendState::Failed {
            state = send_state(now, degraded, false, now);
        }
        next.push(PendingSend {
            state,
            message_id,
            text: attempt.text.clone(),
            visible_text: parsed.text,
            images: parsed.images.into_iter().map(|i| i.path).collect(),
            kind: attempt.kind,
            sent_at_ms: attempt.first_issued,
            removable: false,
        });
    }
    for send in &st.held {
        let message_id = send.payload.message_id().unwrap_or(&send.id);
        if st.tracker.contains_id(message_id) || next.iter().any(|p| p.message_id == message_id) {
            continue;
        }
        let parsed = attachments::parse_user_message(send.payload.prompt());
        next.push(PendingSend {
            state: if send.failure.is_some() {
                SendState::Failed
            } else if degraded {
                SendState::Queued
            } else {
                SendState::Sending
            },
            message_id: message_id.to_owned(),
            text: send.payload.prompt().to_owned(),
            visible_text: parsed.text,
            images: parsed.images.into_iter().map(|i| i.path).collect(),
            kind: match &send.payload.body {
                HeldBody::Command {
                    payload:
                        SessionCommandPayload::Steer { .. }
                        | SessionCommandPayload::PostMessage { .. },
                } => PendingKind::Steer,
                _ => PendingKind::Run,
            },
            sent_at_ms: send.created_at,
            removable: true,
        });
    }
    let live_ids: HashSet<&str> = next.iter().map(|p| p.message_id.as_str()).collect();
    st.grace_started
        .retain(|id, _| live_ids.contains(id.as_str()));
    let changed = next != st.pending;
    if changed {
        let mut echoes = HashMap::with_capacity(next.len());
        for pending in &next {
            let reuse = st.echoes.get(&pending.message_id).filter(|e| {
                e.echo.as_ref().map(|x| x.state) == Some(pending.state)
                    && matches!(e.message.parts.first(), Some(MessagePart::Text { text, .. }) if *text == pending.text)
            });
            let entry = match reuse {
                Some(entry) => entry.clone(),
                None => {
                    let rev = st.tracker.next_rev();
                    Arc::new(Entry {
                        id: pending.message_id.clone(),
                        rev,
                        message: Arc::new(SessionMessageEntry {
                            id: pending.message_id.clone(),
                            role: MessageRole::User,
                            parts: vec![MessagePart::Text {
                                id: "t0".into(),
                                text: pending.text.clone(),
                            }],
                            created_at: pending.sent_at_ms,
                            device_id: device_id.to_owned(),
                            status: Some(MessageStatus::Complete),
                            continuation_of: None,
                            duration_ms: None,
                            author_user_id: None,
                            author_name: None,
                            human_only: false,
                        }),
                        echo: Some(LocalEcho {
                            state: pending.state,
                            sent_at_ms: pending.sent_at_ms,
                        }),
                        append: None,
                    })
                }
            };
            echoes.insert(pending.message_id.clone(), entry);
        }
        st.echoes = echoes;
        st.pending = next;
    }
    changed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MachineWait {
    Up,
    Booting,
    Updating,
    Slow,
}

#[derive(Clone)]
struct LiveFlags {
    working: bool,
    working_since_ms: Option<i64>,
    #[allow(dead_code)]
    cloud_booting: bool,
    restored_at_ms: Option<i64>,
    share_role: cielon_proto::ShareRole,
    read_only: bool,
    frozen: bool,
    archived: bool,
    share_removal_reason: Option<String>,
    host_kind: cielon_proto::SessionHostKind,
    presence: Vec<cielon_proto::PresenceMember>,
    comments: Vec<cielon_proto::SessionComment>,
    comments_state: cielon_proto::SubscriptionState,
}

fn refresh_setup_placeholder(st: &mut CoreState, machine: MachineWait) -> bool {
    let wanted = {
        let transcript = st.tracker.entries();
        let latest_user = st
            .pending
            .iter()
            .rev()
            .find_map(|p| st.echoes.get(&p.message_id))
            .or_else(|| transcript.iter().rev().find(|e| e.role() == MessageRole::User));
        latest_user.filter(|_| machine != MachineWait::Up).and_then(|message| {
            let setup_id = cielon_proto::cloud_setup_entry_id(&message.id);
            let answered = transcript.iter().any(|e| e.id == setup_id)
                || transcript
                    .iter()
                    .position(|e| e.id == message.id)
                    .is_some_and(|ix| ix + 1 < transcript.len());
            let waking = transcript.iter().any(|e| e.role() == MessageRole::Assistant);
            let name = if machine == MachineWait::Updating {
                "Updating the machine"
            } else if machine == MachineWait::Slow {
                "Waking the machine is taking longer than usual"
            } else if waking {
                "Waking the machine"
            } else {
                "Starting a machine"
            };
            (!answered).then(|| (message.id.clone(), setup_id, name, message.message.created_at))
        })
    };
    let next = wanted.map(|(message_id, setup_id, name, created_at)| {
        if let Some(current) = &st.setup_placeholder
            && current.id == setup_id
            && matches!(current.message.parts.first(), Some(MessagePart::Tool { call: cielon_proto::ToolCall::Unknown { name: n, .. }, .. }) if n == name)
        {
            return current.clone();
        }
        Arc::new(Entry {
            id: setup_id.clone(),
            rev: st.tracker.next_rev(),
            message: Arc::new(SessionMessageEntry {
                id: setup_id,
                role: MessageRole::Assistant,
                parts: vec![MessagePart::Tool {
                    id: cielon_proto::cloud_setup_part_id(&message_id, "machine"),
                    call: cielon_proto::ToolCall::Unknown { name: name.into(), input: None },
                    is_error: false,
                    resolved: false,
                    output: None,
                    diff: None,
                    output_ref: None,
                    output_bytes: None,
                    diff_ref: None,
                    diff_stats: None,
                    subagent_ref: None,
                    subagent_status: None,
                    subagent_tail: None,
                    preview_paths: Vec::new(),
                    exit_code: None,
                    output_truncated: false,
                    output_lines: None,
                    review: None,
                    chats: Vec::new(),
                    privacy_suppressed: false,
                    execution_key: None,
                }],
                created_at: created_at + 1,
                device_id: String::new(),
                status: Some(MessageStatus::Streaming),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            }),
            echo: None,
            append: None,
        })
    });
    let changed = next.as_ref().map(|e| (&e.id, e.rev)) != st.setup_placeholder.as_ref().map(|e| (&e.id, e.rev));
    st.setup_placeholder = next;
    changed
}

fn build_snapshot(
    chat_id: &str,
    st: &CoreState,
    change: Option<transcript::TranscriptChange>,
    live: LiveFlags,
    previous: &SessionSnapshot,
) -> SessionSnapshot {
    let transcript = st.tracker.entries();
    let mut entries: Vec<Arc<Entry>> = Vec::with_capacity(transcript.len() + st.pending.len());
    entries.extend(transcript.iter().cloned());
    let transcript_len = entries.len();
    for pending in &st.pending {
        if let Some(echo) = st.echoes.get(&pending.message_id) {
            entries.push(echo.clone());
        }
    }
    if let Some(placeholder) = &st.setup_placeholder {
        entries.push(placeholder.clone());
    }
    let index: HashMap<String, usize> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.clone(), i))
        .collect();
    let streaming = transcript.last().is_some_and(|e| e.is_streaming());
    let mut snapshot = SessionSnapshot {
        chat_id: chat_id.to_owned(),
        revision: st.transcript_revision,
        entries,
        transcript_len,
        streaming,
        working: live.working,
        working_since_ms: live.working_since_ms,
        pending: st.pending.clone(),
        context_usage: st.context_usage,
        mission_board: st.mission_board.clone(),
        hydrated: st.hydrated,
        restored_at_ms: live.restored_at_ms,
        delta: SnapshotDelta::default(),
        share_role: live.share_role,
        read_only: live.read_only,
        frozen: live.frozen,
        archived: live.archived,
        share_removal_reason: live.share_removal_reason,
        host_kind: live.host_kind,
        presence: live.presence,
        comments: live.comments,
        comments_state: live.comments_state,
        index: Arc::new(index),
    };
    snapshot.delta = match change {
        Some(change) if change.reset => SnapshotDelta {
            reset: true,
            changed: snapshot.entries.iter().map(|e| e.id.clone()).collect(),
            removed: Vec::new(),
        },
        _ => snapshot.changes_since(previous),
    };
    snapshot
}

#[derive(Debug)]
pub struct SnapshotWatch {
    cancel: tokio_util::sync::CancellationToken,
}

impl Drop for SnapshotWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone)]
pub struct SessionHandle {
    pub(crate) core: Arc<SessionCore>,
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionHandle")
            .field("chat_id", &self.core.chat_id)
            .finish()
    }
}

impl SessionHandle {
    pub fn chat_id(&self) -> &str {
        &self.core.chat_id
    }

    pub fn subagents(&self) -> Vec<crate::SubagentInfo> {
        let entries = self.snapshot().transcript_messages();
        match self.core.client() {
            Ok(client) => crate::subagents::all_subagents(&entries, &self.core.chat_id, &client.workspace.snapshot()),
            Err(_) => crate::subagents::subagents(&entries),
        }
    }

    pub fn snapshot(&self) -> Arc<SessionSnapshot> {
        self.core.snapshot()
    }

    pub fn dismiss_restored_note(&self) {
        let Ok(client) = self.core.client() else { return };
        let device_id = client
            .workspace
            .snapshot()
            .session(&self.core.chat_id)
            .map(|row| row.device_id.clone());
        if let Some(device_id) = device_id {
            client.dismiss_cloud_store_restored(&device_id);
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<SessionSnapshot>> {
        self.core.subscribe()
    }

    pub fn watch(&self, f: impl Fn(Arc<SessionSnapshot>) + Send + Sync + 'static) -> SnapshotWatch {
        let mut rx = self.subscribe();
        let cancel = tokio_util::sync::CancellationToken::new();
        let token = cancel.clone();
        let runtime = self
            .core
            .client()
            .map(|c| c.runtime.clone())
            .unwrap_or_else(|_| crate::runtime::handle());
        runtime.spawn(async move {
            let first = rx.borrow_and_update().clone();
            f(first);
            loop {
                tokio::select! {
                    _ = token.cancelled() => return,
                    changed = rx.changed() => if changed.is_err() { return },
                }
                let next = rx.borrow_and_update().clone();
                f(next);
            }
        });
        SnapshotWatch { cancel }
    }

    pub fn composer(&self) -> Arc<ComposerState> {
        self.core.composer()
    }

    pub fn set_view_attached(&self, attached: bool) {
        let was = self.core.view_attached.swap(attached, Ordering::AcqRel);
        self.core.touch();
        if attached && !was {
            self.core.attached_at_ms.store(now_ms(), Ordering::Release);
        }
        if attached
            && !was
            && let Some(room) = self.core.room()
        {
            room.kick();
        }
        if attached != was
            && let Ok(client) = self.core.client()
        {
            self.core.refresh_relay(&client);
            self.core.recompute_composer(&client);
        }
        if attached && !was {
            self.mark_seen();
        }
    }

    pub fn mark_seen(&self) {
        if let Ok(client) = self.core.client() {
            client.mark_seen(&self.core.chat_id);
        }
    }

    pub fn share_role(&self) -> cielon_proto::ShareRole {
        self.core
            .client()
            .ok()
            .and_then(|c| c.resolve_chat_meta(&self.core.chat_id))
            .map_or_else(|| self.snapshot().share_role, |m| m.share_role)
    }

    pub fn is_frozen(&self) -> bool {
        self.core
            .client()
            .ok()
            .and_then(|c| c.resolve_chat_meta(&self.core.chat_id))
            .map_or_else(|| self.snapshot().frozen, |m| m.frozen)
    }

    pub fn is_archived(&self) -> bool {
        self.core
            .client()
            .ok()
            .and_then(|c| c.resolve_chat_meta(&self.core.chat_id))
            .map_or_else(|| self.snapshot().archived, |m| m.archived)
    }

    pub fn share_removal_reason(&self) -> Option<String> {
        let from_mp = self
            .core
            .client()
            .ok()
            .and_then(|c| c.share_removal_reason(&self.core.chat_id));
        let from_room = self.core.room().and_then(|r| r.removal_reason());
        combine_removal_reasons(from_mp, from_room)
            .or_else(|| self.snapshot().share_removal_reason.clone())
    }

    pub fn is_read_only(&self) -> bool {
        if self.share_removal_reason().is_some() {
            return true;
        }
        self.core
            .client()
            .ok()
            .and_then(|c| c.resolve_chat_meta(&self.core.chat_id))
            .map_or_else(
                || self.snapshot().read_only,
                |m| m.is_read_only(),
            )
    }

    pub fn supports_control_grants(&self) -> bool {
        self.core
            .client()
            .ok()
            .and_then(|c| c.resolve_chat_meta(&self.core.chat_id))
            .is_some_and(|m| m.supports_control_grants)
    }

    pub fn owner_driven_reason(&self) -> Option<String> {
        self.core
            .client()
            .ok()
            .and_then(|c| c.resolve_chat_meta(&self.core.chat_id))
            .and_then(|m| m.owner_driven_reason)
    }

    pub fn has_active_control_grant(&self) -> bool {
        self.core
            .client()
            .ok()
            .and_then(|c| c.resolve_chat_meta(&self.core.chat_id))
            .is_some_and(|m| {
                !m.frozen
                    && !m.archived
                    && m.owner_driven_reason.is_none()
                    && m.supports_control_grants
                    && m.has_active_control_grant
            })
    }

    pub fn active_control_grant(&self) -> Option<cielon_proto::ControlGrant> {
        self.core
            .client()
            .ok()
            .and_then(|c| c.active_control_grant(&self.core.chat_id))
    }

    pub fn control_grants(&self) -> Vec<cielon_proto::ControlGrant> {
        self.core
            .client()
            .ok()
            .map(|c| c.control_grants(&self.core.chat_id))
            .unwrap_or_default()
    }

    pub fn merge_control_grants(&self, grants: Vec<cielon_proto::ControlGrant>) -> bool {
        self.core
            .client()
            .ok()
            .is_some_and(|c| c.merge_control_grants(&self.core.chat_id, grants))
    }

    pub async fn refresh_control_grants(&self) -> Result<Vec<cielon_proto::ControlGrant>> {
        let client = self.core.client()?;
        if client.is_demo() {
            return Ok(client.control_grants(&self.core.chat_id));
        }
        let Some(live) = client.live() else {
            return Err(ClientError::Storage("signed out".into()));
        };
        let token = client.tokens.bearer().await?;
        let url = format!(
            "{}/chat2/{}/control-grants?afterSeq=0",
            live.edge.trim_end_matches('/'),
            crate::live::urls::encode(&self.core.chat_id)
        );
        let response = crate::auth::http()
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        if !status.is_success() {
            let detail = text.trim();
            let msg = if detail.is_empty() {
                format!("fetch control grants failed HTTP {status}")
            } else {
                format!("fetch control grants failed HTTP {status}: {detail}")
            };
            return Err(ClientError::HostError(msg));
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ControlGrantsResp {
            #[serde(default)]
            grants: Vec<cielon_proto::ControlGrant>,
            #[serde(default)]
            active_grant: Option<cielon_proto::ControlGrant>,
        }
        let mut parsed: ControlGrantsResp =
            serde_json::from_str(&text).map_err(|e| ClientError::HostError(e.to_string()))?;
        if let Some(active) = parsed.active_grant.take() {
            parsed.grants.push(active);
        }
        client.merge_control_grants(&self.core.chat_id, parsed.grants);
        Ok(client.control_grants(&self.core.chat_id))
    }

    pub fn presence(&self) -> Vec<cielon_proto::PresenceMember> {
        let mut members = if let Some(room) = self.core.room() {
            room.presence_snapshot()
        } else if let Ok(client) = self.core.client()
            && let Some(demo) = client.demo()
        {
            demo.multiplayer_state_for(&self.core.chat_id).0
        } else {
            return self.snapshot().presence.clone();
        };
        if let Ok(client) = self.core.client() {
            let st = lock(&self.core.state);
            apply_local_presence_overlay(
                &mut members,
                client.credentials.user_id(),
                &client.config.device_id,
                st.local_presence_open_door,
                st.local_presence_typing_draft.as_deref(),
            );
        }
        members
    }

    pub fn comments(&self) -> Vec<cielon_proto::SessionComment> {
        if let Some(room) = self.core.room() {
            let (head_seq, comments) = room.comments_snapshot();
            let mut st = lock(&self.core.state);
            st.comment_cache.merge(head_seq, comments);
            st.comment_cache.list()
        } else if let Ok(client) = self.core.client()
            && let Some(demo) = client.demo()
        {
            demo.multiplayer_state_for(&self.core.chat_id).1
        } else {
            lock(&self.core.state).comment_cache.list()
        }
    }

    pub fn comments_head_seq(&self) -> u64 {
        if let Some(room) = self.core.room() {
            let (head_seq, comments) = room.comments_snapshot();
            let mut st = lock(&self.core.state);
            st.comment_cache.merge(head_seq, comments);
            return st.comment_cache.head_seq();
        }
        lock(&self.core.state).comment_cache.head_seq()
    }

    #[doc(hidden)]
    pub fn merge_comments_snapshot(
        &self,
        head_seq: u64,
        comments: Vec<cielon_proto::SessionComment>,
    ) -> Vec<cielon_proto::SessionComment> {
        let list = {
            let mut st = lock(&self.core.state);
            st.comment_cache.merge(head_seq, comments);
            st.comment_cache.list()
        };
        self.core.refresh();
        list
    }

    fn ensure_writable(&self) -> Result<()> {
        if self.is_read_only() {
            return Err(ClientError::HostError(
                "read_only: viewing read-only session".into(),
            ));
        }
        Ok(())
    }

    pub async fn post_comment(
        &self,
        body: String,
        reply_to_message_id: Option<String>,
    ) -> Result<cielon_proto::SessionComment> {
        if body.trim().is_empty() {
            return Err(ClientError::InvalidArgument("empty comment".into()));
        }
        let client = self.core.client()?;
        if let Some(demo) = client.demo() {
            let comment = demo.post_comment(&self.core.chat_id, body, reply_to_message_id)?;
            self.core.refresh();
            return Ok(comment);
        }
        let Some(live) = client.live() else {
            return Err(ClientError::Storage("signed out".into()));
        };
        let token = client.tokens.bearer().await?;
        let url = crate::live::urls::chat_comments(&live.edge, &self.core.chat_id);
        let payload = serde_json::json!({
            "body": body,
            "mentions": Vec::<String>::new(),
            "replyToMessageId": reply_to_message_id,
        });
        let response = crate::auth::http()
            .post(url)
            .bearer_auth(token)
            .json(&payload)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let comment = parse_comment_response(status, &text, "post comment")?
            .ok_or_else(|| ClientError::HostError("post comment: empty response".into()))?;
        lock(&self.core.state)
            .comment_cache
            .merge(0, vec![comment.clone()]);
        if let Some(room) = self.core.room() {
            room.merge_comments(0, vec![comment.clone()]);
        }
        self.core.refresh();
        Ok(comment)
    }

    pub async fn edit_comment(
        &self,
        comment_id: String,
        body: String,
    ) -> Result<cielon_proto::SessionComment> {
        if body.trim().is_empty() {
            return Err(ClientError::InvalidArgument("empty comment".into()));
        }
        let client = self.core.client()?;
        if let Some(demo) = client.demo() {
            let comment = demo.edit_comment(&self.core.chat_id, &comment_id, body)?;
            self.core.refresh();
            return Ok(comment);
        }
        let Some(live) = client.live() else {
            return Err(ClientError::Storage("signed out".into()));
        };
        let token = client.tokens.bearer().await?;
        let url = crate::live::urls::chat_comment(&live.edge, &self.core.chat_id, &comment_id);
        let response = crate::auth::http()
            .patch(url)
            .bearer_auth(token)
            .json(&serde_json::json!({ "body": body }))
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let comment = parse_comment_response(status, &text, "edit comment")?
            .ok_or_else(|| ClientError::HostError("edit comment: empty response".into()))?;
        lock(&self.core.state)
            .comment_cache
            .merge(0, vec![comment.clone()]);
        if let Some(room) = self.core.room() {
            room.merge_comments(0, vec![comment.clone()]);
        }
        self.core.refresh();
        Ok(comment)
    }

    pub async fn delete_comment(&self, comment_id: String) -> Result<()> {
        let client = self.core.client()?;
        if let Some(demo) = client.demo() {
            demo.delete_comment(&self.core.chat_id, &comment_id)?;
            self.core.refresh();
            return Ok(());
        }
        let Some(live) = client.live() else {
            return Err(ClientError::Storage("signed out".into()));
        };
        let token = client.tokens.bearer().await?;
        let url = crate::live::urls::chat_comment(&live.edge, &self.core.chat_id, &comment_id);
        let response = crate::auth::http()
            .delete(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        let parsed = parse_comment_response(status, &text, "delete comment")?;
        if let Some(tombstone) = parsed {
            lock(&self.core.state)
                .comment_cache
                .merge(0, vec![tombstone.clone()]);
            if let Some(room) = self.core.room() {
                room.merge_comments(0, vec![tombstone]);
            }
        } else if let Some(mut existing) = self
            .comments()
            .into_iter()
            .find(|c| c.id == comment_id)
        {
            existing.deleted_at = Some(now_ms());
            lock(&self.core.state)
                .comment_cache
                .merge(0, vec![existing.clone()]);
            if let Some(room) = self.core.room() {
                room.merge_comments(0, vec![existing]);
            }
        }
        self.core.refresh();
        Ok(())
    }

    pub async fn set_presence(&self, state: cielon_proto::PresenceState) -> Result<()> {
        self.set_presence_update(state, None, None).await
    }

    pub async fn set_presence_update(
        &self,
        state: cielon_proto::PresenceState,
        open_door: Option<bool>,
        typing_draft: Option<Option<String>>,
    ) -> Result<()> {
        let client = self.core.client()?;
        let sanitized_draft = match typing_draft {
            Some(Some(raw)) => Some(sanitize_typing_draft(&raw)),
            Some(None) => Some(None),
            None => None,
        };
        {
            let mut st = lock(&self.core.state);
            if state == cielon_proto::PresenceState::Left {
                st.local_presence_open_door = None;
                st.local_presence_typing_draft = None;
            } else {
                match open_door {
                    Some(true) => st.local_presence_open_door = Some(true),
                    Some(false) => st.local_presence_open_door = None,
                    None => {}
                }
                if state != cielon_proto::PresenceState::Typing {
                    st.local_presence_typing_draft = None;
                } else {
                    st.local_presence_typing_draft = match &sanitized_draft {
                        Some(Some(clean)) => Some(clean.clone()),
                        Some(None) | None => None,
                    };
                }
            }
        }
        if let Some(demo) = client.demo() {
            demo.set_presence(&self.core.chat_id, state)?;
            self.core.refresh();
            return Ok(());
        }
        if let Some(room) = self.core.room() {
            room.send_presence_update(state, open_door, sanitized_draft);
        }
        self.core.refresh();
        Ok(())
    }

    pub fn send(&self, request: SendRequest) -> Result<SendOutcome> {
        self.ensure_writable()?;
        let client = self.core.client()?;
        let meta = client
            .resolve_chat_meta(&self.core.chat_id)
            .ok_or_else(|| ClientError::NotFound(self.core.chat_id.clone()))?;
        if request.text.trim().is_empty() && request.attachments.is_empty() {
            return Err(ClientError::InvalidArgument("empty message".into()));
        }
        let composer = self.composer();
        let starting = composer
            .pending_sends
            .iter()
            .any(|p| p.kind == PendingKind::Run && p.state == SendState::Sending);
        let busy = composer.live.turn_running || starting;
        let caps = &composer.host.capabilities;
        if !request.attachments.is_empty()
            && !composer.host.capabilities.queued_attachments
            && !client.is_demo()
        {
            return Err(ClientError::Unsupported(
                "the host is too old for image attachments — update Cielon on it".into(),
            ));
        }
        let via_store = !request.attachments.is_empty()
            && client.live().is_some()
            && cielon_proto::is_cloud_device(&meta.device_id, "")
            && composer.host.capabilities.attachment_store;
        let refs = client.stage_attachments(
            &self.core.chat_id,
            &meta.device_id,
            &request.attachments,
            via_store,
        )?;
        let prompt_text = request.text.trim_end().to_owned();
        let device_id = client.config.device_id.clone();

        let steer = busy
            && request.busy == BusyPolicy::Steer
            && caps.mid_turn_steering == Some(true)
            && refs.is_empty();
        let outcome = if !steer
            && busy
            && caps.message_queue
            && (refs.is_empty() || caps.queue_attachments)
        {
            let text = if refs.is_empty() || caps.clean_attachment_text {
                if prompt_text.is_empty() {
                    attachments::ATTACHMENT_ONLY_TEXT.to_owned()
                } else {
                    prompt_text.clone()
                }
            } else {
                attachments::with_attachments(&prompt_text, &refs)
            };
            let id = self.enqueue_inner(
                &device_id,
                &text,
                refs.clone(),
                request.busy == BusyPolicy::Queue,
            )?;
            SendOutcome::Queued { queue_id: id }
        } else {
            let content = attachments::with_attachments(&prompt_text, &refs);
            let message_id = crate::new_id();
            if busy {
                self.send_command(
                    &client,
                    &device_id,
                    SessionCommandPayload::Steer {
                        prompt: content,
                        message_id: Some(message_id.clone()),
                    },
                    &refs,
                    via_store,
                )?;
                SendOutcome::Steered { message_id }
            } else {
                let config = meta.config.as_ref();
                let request = RunRequest {
                    prompt: content,
                    harness: config.map(|c| c.harness),
                    model: config.and_then(|c| c.model.clone()),
                    reasoning: config.and_then(|c| c.reasoning),
                    model_options: config.map(|c| c.model_options.clone()).unwrap_or_default(),
                    cwd: meta.cwd.clone().unwrap_or_else(|| "~".into()),
                    sandbox: config.map_or(SandboxLevel::WorkspaceWrite, |c| c.sandbox),
                    auto_approve: false,
                    access: config.map(|c| c.access).unwrap_or_default(),
                    plan: config.is_some_and(|c| c.plan),
                    code_mode: false,
                    zeron_mcp_only: false,
                    resume: None,
                    attachments: refs.clone(),
                    worktree: request.worktree.clone(),
                    mcp: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                    system_instructions: None,
                    disable_native_subagents: false,
                };
                self.send_command(
                    &client,
                    &device_id,
                    SessionCommandPayload::Run {
                        request,
                        message_id: message_id.clone(),
                    },
                    &refs,
                    via_store,
                )?;
                SendOutcome::Started { message_id }
            }
        };
        if let SendOutcome::Started { message_id } | SendOutcome::Steered { message_id } = &outcome
        {
            let id = message_id.clone();
            self.core.update_state(|st| st.last_submitted = Some(id));
        }
        client.after_command(&self.core, !refs.is_empty());
        Ok(outcome)
    }

    fn send_command(
        &self,
        client: &Arc<ClientInner>,
        device_id: &str,
        payload: SessionCommandPayload,
        refs: &[String],
        via_store: bool,
    ) -> Result<()> {
        if via_store || self.behind_held(client) {
            let id = crate::new_id();
            self.hold(client, &id, HeldBody::Command { payload }, refs)
        } else {
            self.core.queue_command(device_id, payload).map(|_| ())
        }
    }

    fn behind_held(&self, client: &Arc<ClientInner>) -> bool {
        client.live().is_some_and(|live| {
            live.store
                .has_active_held_send(&self.core.chat_id)
                .unwrap_or(false)
        })
    }

    fn hold(
        &self,
        client: &Arc<ClientInner>,
        id: &str,
        body: HeldBody,
        refs: &[String],
    ) -> Result<()> {
        let Some(live) = client.live() else {
            return Err(ClientError::Storage("signed out".into()));
        };
        let payload = HeldPayload {
            body,
            uploads: refs
                .iter()
                .filter_map(|r| attachments::parse_pending_ref(r))
                .map(|(upload_id, file_name)| HeldUpload {
                    upload_id: upload_id.to_owned(),
                    file_name: file_name.to_owned(),
                })
                .filter(|upload| {
                    live.escorts
                        .load(&upload.upload_id)
                        .is_some_and(|(meta, _)| meta.via_store)
                })
                .collect(),
            also_peer: false,
        };
        let message_id = match &payload.body {
            HeldBody::Row { item } => Some(item.id.clone()),
            HeldBody::Command { .. } => payload.message_id().map(str::to_owned),
        };
        if let Some(message_id) = message_id {
            for upload in &payload.uploads {
                live.escorts.keep_for(&upload.upload_id, &message_id);
            }
            if !payload.uploads.is_empty() {
                lock(&self.core.state)
                    .kept
                    .entry(message_id)
                    .or_default()
                    .extend(payload.uploads.iter().map(|u| u.upload_id.clone()));
            }
        }
        live.store
            .hold_send(id, &self.core.chat_id, &payload, now_ms())
            .map_err(|err| ClientError::Storage(err.to_string()))?;
        self.core.reload_held();
        live.held.spawn(client, &self.core.chat_id);
        Ok(())
    }

    pub fn remove_send(&self, message_id: &str) -> Result<bool> {
        self.ensure_writable()?;
        let client = self.core.client()?;
        let Some(live) = client.live() else {
            return Ok(false);
        };
        let held = live
            .store
            .held_sends_for(&self.core.chat_id)
            .map_err(|err| ClientError::Storage(err.to_string()))?;
        let Some(send) = held
            .iter()
            .find(|send| send.payload.message_id() == Some(message_id) || send.id == message_id)
        else {
            return Ok(false);
        };
        let removed = live.held.remove(&client, &send.id)?;
        self.core.reload_held();
        Ok(removed)
    }

    pub fn interrupt(&self) -> Result<()> {
        self.ensure_writable()?;
        let client = self.core.client()?;
        self.core.queue_command(
            &client.config.device_id,
            SessionCommandPayload::Interrupt {},
        )?;
        client.after_command(&self.core, false);
        Ok(())
    }

    pub fn respond_input(&self, request_id: &str, answers: Vec<UserInputAnswer>) -> Result<()> {
        self.ensure_writable()?;
        let client = self.core.client()?;
        self.core.queue_command(
            &client.config.device_id,
            SessionCommandPayload::RespondInput {
                request_id: request_id.to_owned(),
                answers,
            },
        )?;
        client.after_command(&self.core, false);
        Ok(())
    }

    fn enqueue_inner(
        &self,
        device_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
    ) -> Result<String> {
        let mut item = QueuedMessage::new(crate::new_id(), text, device_id);
        item.attachments = attachments;
        item.hold_for_turn_end = hold_for_turn_end;
        item.issued_at = now_ms();
        let id = item.id.clone();
        let client = self.core.client()?;
        let stored = client.live().is_some_and(|live| {
            item.attachments
                .iter()
                .filter_map(|r| attachments::parse_pending_ref(r))
                .any(|(upload_id, _)| {
                    live.escorts
                        .load(upload_id)
                        .is_some_and(|(meta, _)| meta.via_store)
                })
        });
        if stored || self.behind_held(&client) {
            let refs = item.attachments.clone();
            self.hold(&client, &id, HeldBody::Row { item }, &refs)?;
        } else {
            self.core.write(|doc| doc.push_queued(&item))?;
        }
        Ok(id)
    }

    pub fn enqueue(
        &self,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
    ) -> Result<String> {
        self.ensure_writable()?;
        let client = self.core.client()?;
        if text.trim().is_empty() {
            return Err(ClientError::InvalidArgument("empty message".into()));
        }
        let id = self.enqueue_inner(
            &client.config.device_id,
            text,
            attachments,
            hold_for_turn_end,
        )?;
        client.after_command(&self.core, false);
        Ok(id)
    }

    pub fn move_queued(&self, id: &str, to: usize) -> Result<bool> {
        self.ensure_writable()?;
        {
            let st = lock(&self.core.state);
            let row = st.queue.iter().find(|q| q.id == id);
            if row.is_none_or(|r| r.delivery_gate.is_some())
                || st.queue_actions_pending.contains(id)
            {
                return Ok(false);
            }
        }
        let moved = self.core.write(|doc| doc.move_queued(id, to))?;
        if moved && let Ok(client) = self.core.client() {
            client.after_command(&self.core, false);
        }
        Ok(moved)
    }

    pub fn move_queued_by(&self, id: &str, delta: i32) -> Result<bool> {
        let (from, count) = {
            let st = lock(&self.core.state);
            (st.queue.iter().position(|q| q.id == id), st.queue.len())
        };
        let Some(from) = from else { return Ok(false) };
        let to = from as i64 + delta as i64;
        if to < 0 || to >= count as i64 {
            return Ok(false);
        }
        self.move_queued(id, to as usize)
    }

    async fn queue_rpc(
        &self,
        method: &'static str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let client = self.core.client()?;
        let host = self.composer().host.device_id.clone();
        if host.is_empty() {
            return Err(ClientError::HostUnavailable("no host".into()));
        }
        client.host_rpc(&host, method, params).await
    }

    pub async fn begin_queued_edit(&self, id: &str, instance_id: &str) -> QueueEditStart {
        if self.is_read_only() {
            return QueueEditStart::Unavailable;
        }
        let composer = self.composer();
        if !composer.host.capabilities.queue_edit_lease
            || !composer
                .queue
                .iter()
                .any(|q| q.id == id && !q.action_pending)
        {
            return QueueEditStart::Unavailable;
        }
        let Ok(client) = self.core.client() else {
            return QueueEditStart::Unavailable;
        };
        let reply = self
            .queue_rpc(
                cielon_rpc::methods::BEGIN_QUEUED_MESSAGE_EDIT,
                serde_json::json!({
                    "chatId": self.core.chat_id,
                    "id": id,
                    "editorDeviceId": client.config.device_id,
                    "editorInstanceId": instance_id,
                }),
            )
            .await;
        match reply {
            Ok(value) => match value.get("outcome").and_then(|o| o.as_str()) {
                Some("acquired") => {
                    let field = |k: &str| value.get(k).and_then(|v| v.as_str()).map(str::to_owned);
                    match (
                        field("leaseId"),
                        field("baseTextHash"),
                        value.get("expiresAtMs").and_then(|v| v.as_i64()),
                    ) {
                        (Some(lease_id), Some(base_text_hash), Some(expires_at_ms)) => {
                            QueueEditStart::Acquired(QueueEditLease {
                                row_id: id.to_owned(),
                                lease_id,
                                text: field("text").unwrap_or_default(),
                                base_text_hash,
                                expires_at_ms,
                            })
                        }
                        _ => QueueEditStart::Unavailable,
                    }
                }
                Some("locked") => QueueEditStart::Locked,
                _ => QueueEditStart::Missing,
            },
            Err(_) => QueueEditStart::Unavailable,
        }
    }

    pub async fn renew_queued_edit(&self, lease: &QueueEditLease) -> bool {
        self.queue_rpc(
            cielon_rpc::methods::RENEW_QUEUED_MESSAGE_EDIT,
            serde_json::json!({
                "chatId": self.core.chat_id,
                "id": lease.row_id,
                "leaseId": lease.lease_id,
            }),
        )
        .await
        .is_ok_and(|v| v.get("outcome").and_then(|o| o.as_str()) == Some("renewed"))
    }

    pub async fn finish_queued_edit(
        &self,
        lease: &QueueEditLease,
        action: QueueEditAction,
        text: Option<String>,
    ) -> QueueEditFinish {
        let mut params = serde_json::json!({
            "chatId": self.core.chat_id,
            "id": lease.row_id,
            "leaseId": lease.lease_id,
            "action": action.wire(),
            "expectedTextHash": lease.base_text_hash,
        });
        if let Some(text) = text {
            params["text"] = serde_json::Value::String(text);
        }
        match self
            .queue_rpc(cielon_rpc::methods::FINISH_QUEUED_MESSAGE_EDIT, params)
            .await
        {
            Ok(value) => match value.get("outcome").and_then(|o| o.as_str()) {
                Some("committed" | "cancelled" | "discarded" | "released") => {
                    QueueEditFinish::Finished
                }
                Some("conflict") => QueueEditFinish::Conflict,
                Some("missing") => QueueEditFinish::Missing,
                _ => QueueEditFinish::Lost,
            },
            Err(_) => QueueEditFinish::Unavailable,
        }
    }

    async fn queue_action(&self, id: &str, action: QueueAction) -> Result<bool> {
        self.ensure_writable()?;
        let send_now = action != QueueAction::Remove;
        {
            let mut st = lock(&self.core.state);
            let Some(row) = st.queue.iter().find(|q| q.id == id) else {
                return Ok(false);
            };
            if st.queue_actions_pending.contains(id) || (send_now && row.delivery_gate.is_some()) {
                return Ok(false);
            }
            st.queue_actions_pending.insert(id.to_owned());
            st.queue_error = None;
        }
        if let Ok(client) = self.core.client() {
            self.core.recompute_composer(&client);
        }
        let method = match action {
            QueueAction::SendNow => cielon_rpc::methods::SEND_QUEUED_MESSAGE_NOW,
            QueueAction::Steer => cielon_rpc::methods::STEER_QUEUED_MESSAGE_NOW,
            QueueAction::Remove => cielon_rpc::methods::REMOVE_QUEUED_MESSAGE,
        };
        let result = self
            .queue_rpc(
                method,
                serde_json::json!({ "chatId": self.core.chat_id, "id": id }),
            )
            .await;
        let label = if send_now { "send now" } else { "remove" };
        let key = if send_now { "sent" } else { "removed" };
        let outcome = match result {
            Ok(value) if value.get(key).and_then(|v| v.as_bool()) == Some(true) => {
                if !send_now {
                    let _ = self.core.write(|doc| doc.remove_queued(id));
                }
                Ok(true)
            }
            Ok(_) => Err(
                "The host did not confirm the action. The message may have already left the queue."
                    .to_owned(),
            ),
            Err(err) => Err(format!(
                "Couldn't complete {label}. Check the connection to the chat host and the queue before retrying. ({err})"
            )),
        };
        let id = id.to_owned();
        match outcome {
            Ok(done) => {
                self.core.update_state(|st| {
                    st.queue_actions_pending.remove(&id);
                });
                Ok(done)
            }
            Err(message) => {
                self.core.update_state(|st| {
                    st.queue_actions_pending.remove(&id);
                    st.queue_error = Some(message.clone());
                });
                Err(ClientError::HostUnavailable(message))
            }
        }
    }

    pub async fn send_queued_now(&self, id: &str) -> Result<bool> {
        self.queue_action(id, QueueAction::SendNow).await
    }

    pub async fn steer_queued_now(&self, id: &str) -> Result<bool> {
        self.queue_action(id, QueueAction::Steer).await
    }

    pub async fn deliver_queued_now(&self, id: &str) -> Result<bool> {
        let has_attachments = lock(&self.core.state)
            .queue
            .iter()
            .any(|q| q.id == id && !q.attachments.is_empty());
        if has_attachments {
            self.send_queued_now(id).await
        } else {
            self.steer_queued_now(id).await
        }
    }

    pub async fn remove_queued(&self, id: &str) -> Result<bool> {
        self.queue_action(id, QueueAction::Remove).await
    }

    pub fn clear_queue_error(&self) {
        self.core.update_state(|st| st.queue_error = None);
    }

    pub fn retry_delivery(&self) -> Result<()> {
        self.ensure_writable()?;
        let client = self.core.client()?;
        let now = now_ms();
        let device_id = client.config.device_id.clone();
        if let Some(live) = client.live() {
            live.store
                .retry_held_sends(&self.core.chat_id, now)
                .map_err(|err| ClientError::Storage(err.to_string()))?;
            self.core.reload_held();
            live.held.kick();
            live.held.spawn(&client, &self.core.chat_id);
        }
        let (commands, pending_ids) = {
            let mut st = lock(&self.core.state);
            let ids: Vec<String> = st.pending.iter().map(|p| p.message_id.clone()).collect();
            for id in &ids {
                st.grace_started.insert(id.clone(), now);
            }
            (st.commands.clone(), ids)
        };
        let landed = |id: &str| !pending_ids.iter().any(|p| p == id);
        let mut latest_dead: HashMap<String, SessionCommandEntry> = HashMap::new();
        let mut live: HashSet<String> = HashSet::new();
        for command in &commands {
            if command.issued_by != device_id {
                continue;
            }
            let message_id = match &command.payload {
                SessionCommandPayload::Run { message_id, .. } => message_id.clone(),
                SessionCommandPayload::Steer {
                    message_id: Some(message_id),
                    ..
                } => message_id.clone(),
                SessionCommandPayload::PostMessage { message_id, .. } => message_id.clone(),
                _ => continue,
            };
            if landed(&message_id) {
                continue;
            }
            let expired = now >= command.effective_expiry();
            match command.status {
                SessionCommandStatus::Pending if !expired => {
                    live.insert(message_id);
                }
                SessionCommandStatus::Applied => {
                    live.insert(message_id);
                }
                SessionCommandStatus::Rejected
                | SessionCommandStatus::Expired
                | SessionCommandStatus::Pending => {
                    let newer = latest_dead
                        .get(&message_id)
                        .is_none_or(|existing| existing.issued_at < command.issued_at);
                    if newer {
                        latest_dead.insert(message_id, command.clone());
                    }
                }
                _ => {}
            }
        }
        for (message_id, attempt) in latest_dead {
            if live.contains(&message_id) {
                continue;
            }
            tracing::info!(chat = %self.core.chat_id, old = %attempt.id, "retry re-issues a dead send attempt");
            let uploads = command_uploads(&attempt.payload);
            let kept = !uploads.is_empty()
                && client
                    .live()
                    .is_some_and(|live| uploads.iter().all(|id| live.escorts.stored(id)));
            if kept {
                let refs: Vec<String> = match &attempt.payload {
                    SessionCommandPayload::Run { request, .. } => request.attachments.clone(),
                    SessionCommandPayload::Steer { prompt, .. } => {
                        attachments::parse_user_message(prompt)
                            .images
                            .into_iter()
                            .map(|image| image.path)
                            .collect()
                    }
                    SessionCommandPayload::PostMessage { text, .. } => {
                        attachments::parse_user_message(text)
                            .images
                            .into_iter()
                            .map(|image| image.path)
                            .collect()
                    }
                    _ => Vec::new(),
                };
                self.hold(
                    &client,
                    &crate::new_id(),
                    HeldBody::Command {
                        payload: attempt.payload.clone(),
                    },
                    &refs,
                )?;
            } else {
                self.core
                    .queue_command(&device_id, attempt.payload.clone())?;
            }
        }
        self.core.refresh();
        client.after_command(&self.core, true);
        client.kick_room(&self.core.chat_id);
        Ok(())
    }
}

fn sanitize_typing_draft(raw: &str) -> Option<String> {
    const MAX_TYPING_DRAFT_CHARS: usize = 240;
    let mut out = String::new();
    let mut last_space = true;
    for ch in raw.chars() {
        if ch.is_control() && !ch.is_whitespace() {
            continue;
        }
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
            continue;
        }
        out.push(ch);
        last_space = false;
        if out.chars().count() >= MAX_TYPING_DRAFT_CHARS {
            break;
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn apply_local_presence_overlay(
    members: &mut [cielon_proto::PresenceMember],
    user_id: &str,
    device_id: &str,
    open_door: Option<bool>,
    typing_draft: Option<&str>,
) {
    for member in members {
        if member.device_id == device_id
            && (user_id.is_empty() || member.user_id == user_id)
            && member.state != cielon_proto::PresenceState::Left
        {
            if member.open_door.is_none() {
                member.open_door = open_door;
            }
            if member.typing_draft.is_none()
                && member.state == cielon_proto::PresenceState::Typing
            {
                member.typing_draft = typing_draft.map(str::to_owned);
            }
        }
    }
}

fn parse_comment_response(
    status: reqwest::StatusCode,
    text: &str,
    op: &str,
) -> Result<Option<cielon_proto::SessionComment>> {
    if !status.is_success() {
        let detail = text.trim();
        let msg = if detail.is_empty() {
            format!("{op} failed HTTP {status}")
        } else {
            format!("{op} failed HTTP {status}: {detail}")
        };
        return Err(ClientError::HostError(msg));
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| ClientError::HostError(e.to_string()))?;
    if let Some(comment) = value.get("comment") {
        let parsed: cielon_proto::SessionComment = serde_json::from_value(comment.clone())
            .map_err(|e| ClientError::HostError(e.to_string()))?;
        return Ok(Some(parsed));
    }
    if value.get("id").is_some() && value.get("chatId").is_some() {
        let parsed: cielon_proto::SessionComment =
            serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))?;
        return Ok(Some(parsed));
    }
    Ok(None)
}

#[cfg(test)]
mod setup_placeholder_tests {
    use super::*;

    fn state_with_pending_send() -> CoreState {
        let mut st = CoreState {
            tracker: Tracker::new(),
            queue: Vec::new(),
            commands: Vec::new(),
            held: Vec::new(),
            kept: HashMap::new(),
            context_usage: None,
            mission_board: None,
            echoes: HashMap::new(),
            setup_placeholder: None,
            pending: Vec::new(),
            grace_started: HashMap::new(),
            queue_actions_pending: HashSet::new(),
            queue_error: None,
            last_submitted: None,
            transfer_progress: None,
            hydrated: true,
            comment_cache: CommentCache::default(),
            local_presence_open_door: None,
            local_presence_typing_draft: None,
            transcript_revision: 0,
            composer_revision: 0,
        };
        let pending = PendingSend {
            message_id: "m1".into(),
            text: "read the readme".into(),
            visible_text: "read the readme".into(),
            images: Vec::new(),
            kind: PendingKind::Run,
            sent_at_ms: 1_000,
            state: crate::connectivity::SendState::Sending,
            removable: false,
        };
        st.echoes.insert(
            "m1".into(),
            Arc::new(Entry {
                id: "m1".into(),
                rev: 1,
                message: Arc::new(SessionMessageEntry {
                    id: "m1".into(),
                    role: MessageRole::User,
                    parts: vec![MessagePart::Text { id: "t0".into(), text: pending.text.clone() }],
                    created_at: 1_000,
                    device_id: "phone".into(),
                    status: Some(MessageStatus::Complete),
                    continuation_of: None,
                    duration_ms: None,
                    author_user_id: None,
                    author_name: None,
                    human_only: false,
                }),
                echo: Some(LocalEcho { state: pending.state, sent_at_ms: 1_000 }),
                append: None,
            }),
        );
        st.pending.push(pending);
        st
    }

    #[test]
    fn a_new_cloud_chat_shows_its_machine_starting_until_the_machine_is_up() {
        let mut st = state_with_pending_send();
        assert!(refresh_setup_placeholder(&mut st, MachineWait::Booting));
        let placeholder = st.setup_placeholder.clone().expect("placeholder under the message");
        assert_eq!(placeholder.id, cielon_proto::cloud_setup_entry_id("m1"));
        assert!(placeholder.is_streaming());
        assert!(matches!(
            placeholder.message.parts.first(),
            Some(MessagePart::Tool { call: cielon_proto::ToolCall::Unknown { name, .. }, .. }) if name == "Starting a machine"
        ));
        assert!(!refresh_setup_placeholder(&mut st, MachineWait::Booting));
        assert!(Arc::ptr_eq(&placeholder, st.setup_placeholder.as_ref().unwrap()));
        assert!(refresh_setup_placeholder(&mut st, MachineWait::Up));
        assert!(st.setup_placeholder.is_none());
    }

    #[test]
    fn a_chat_on_a_machine_that_is_up_shows_no_placeholder() {
        let mut st = state_with_pending_send();
        assert!(!refresh_setup_placeholder(&mut st, MachineWait::Up));
        assert!(st.setup_placeholder.is_none());
    }

    fn step_name(st: &CoreState) -> Option<String> {
        match st.setup_placeholder.as_ref()?.message.parts.first() {
            Some(MessagePart::Tool { call: cielon_proto::ToolCall::Unknown { name, .. }, .. }) => {
                Some(name.clone())
            }
            _ => None,
        }
    }

    #[test]
    fn a_woken_machine_that_updates_before_it_answers_says_so() {
        let mut st = state_with_pending_send();
        assert!(refresh_setup_placeholder(&mut st, MachineWait::Booting));
        assert_eq!(step_name(&st).as_deref(), Some("Starting a machine"));
        assert!(refresh_setup_placeholder(&mut st, MachineWait::Updating));
        assert_eq!(st.setup_placeholder.as_ref().unwrap().id, cielon_proto::cloud_setup_entry_id("m1"));
        assert_eq!(step_name(&st).as_deref(), Some("Updating the machine"));
        assert!(!refresh_setup_placeholder(&mut st, MachineWait::Updating));
        assert!(refresh_setup_placeholder(&mut st, MachineWait::Up));
        assert!(st.setup_placeholder.is_none());
    }

    #[test]
    fn a_wake_taking_longer_than_usual_says_so() {
        let mut st = state_with_pending_send();
        assert!(refresh_setup_placeholder(&mut st, MachineWait::Slow));
        assert_eq!(
            step_name(&st).as_deref(),
            Some("Waking the machine is taking longer than usual")
        );
        assert!(refresh_setup_placeholder(&mut st, MachineWait::Up));
        assert!(st.setup_placeholder.is_none());
    }

    #[test]
    fn a_send_its_machine_updates_for_is_not_failed_for_its_age() {
        let mut st = state_with_pending_send();
        st.pending.clear();
        st.echoes.clear();
        st.commands = vec![cielon_doc::SessionCommandEntry {
            id: "cmd1".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "read the readme".into(),
                message_id: Some("m1".into()),
            },
            issued_by: "phone".into(),
            issued_at: 1_000,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        }];
        let late = 1_000 + crate::connectivity::UNDELIVERED_GRACE_MS + 1;
        derive_pending(&mut st, "phone", false, false, late);
        assert_eq!(st.pending[0].state, SendState::Failed, "late, nothing holds it");
        derive_pending(&mut st, "phone", false, true, late);
        assert_eq!(st.pending[0].state, SendState::Sending, "its machine updates first");
        st.commands[0].status = SessionCommandStatus::Rejected;
        derive_pending(&mut st, "phone", false, true, late);
        assert_eq!(st.pending[0].state, SendState::Failed);
    }

    fn make_comment(id: &str, seq: u64, rev_seq: Option<u64>, body: &str, deleted_at: Option<i64>) -> cielon_proto::SessionComment {
        cielon_proto::SessionComment {
            seq,
            rev_seq,
            id: id.into(),
            chat_id: "c1".into(),
            author_user_id: "u1".into(),
            body: body.into(),
            reply_to_message_id: None,
            mentions: Vec::new(),
            created_at: 100,
            edited_at: rev_seq.map(|_| 200),
            deleted_at,
            ..Default::default()
        }
    }

    #[test]
    fn comment_cache_rejects_stale_snapshots_and_preserves_tombstones() {
        let mut cache = CommentCache::default();
        let initial = make_comment("cmt-1", 3, None, "v1", None);
        assert!(cache.merge(3, vec![initial.clone()]));
        assert_eq!(cache.head_seq(), 3);

        // Newer edit arrives with rev_seq = 5 and higher head_seq.
        let edited = make_comment("cmt-1", 3, Some(5), "v2-edited", None);
        assert!(cache.merge(6, vec![edited.clone()]));
        assert_eq!(cache.head_seq(), 6);
        assert_eq!(cache.list()[0].body, "v2-edited");

        // Delayed lower-watermark snapshot must not rewind body or head_seq.
        assert!(!cache.merge(2, vec![initial.clone()]));
        assert_eq!(cache.head_seq(), 6);
        assert_eq!(cache.list()[0].body, "v2-edited");

        // Deletion tombstone wins over equal-watermark live comment and survives stale snapshots.
        let deleted = make_comment("cmt-1", 3, Some(8), "v2-edited", Some(900));
        assert!(cache.merge(8, vec![deleted]));
        assert_eq!(cache.head_seq(), 8);
        assert!(cache.list()[0].deleted_at.is_some());

        let stale_live_same_wm = make_comment("cmt-1", 3, Some(8), "resurrected", None);
        assert!(!cache.merge(4, vec![stale_live_same_wm, initial]));
        assert_eq!(cache.head_seq(), 8);
        assert!(cache.list()[0].deleted_at.is_some());
        assert_eq!(cache.list()[0].body, "v2-edited");
    }
}
