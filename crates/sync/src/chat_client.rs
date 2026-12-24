use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::chat_frames::{self as wire, frame_type};
use crate::env::SyncEnv;
use crate::types::{StaticUrl, SyncError, UrlProvider};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const HELLO_DEADLINE: Duration = Duration::from_secs(15);
const BACKFILL_DEADLINE: Duration = Duration::from_secs(120);
const PROBE_DEADLINE: Duration = Duration::from_secs(10);
const BACKOFF_BASE: Duration = Duration::from_millis(250);
const BACKOFF_CAP: Duration = Duration::from_secs(16);
const STABLE_RESET: Duration = Duration::from_secs(30);
const OFFLINE_PARK_RECHECK: Duration = Duration::from_secs(30);
const PROBE_QUIET_DEFAULT: Duration = Duration::from_secs(900);
const VIEWER_HEAD_CHECK: Duration = Duration::from_secs(10);
const CHECKPOINT_FETCH_DEADLINE: Duration = Duration::from_secs(300);
const QUOTA_RETRY: Duration = Duration::from_secs(5);
const HTTP_THROTTLE_BASE: Duration = Duration::from_secs(5);
const HTTP_THROTTLE_MIN: Duration = Duration::from_secs(1);
const HTTP_THROTTLE_CAP: Duration = Duration::from_secs(60);
const MAX_CHECKPOINT_BUFFERED_FRAMES: usize = 4_096;
const MAX_CHECKPOINT_BUFFERED_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PUSH_BYTES: usize = 1024 * 1024 - 4096;

#[derive(Clone, Copy, Debug)]
pub struct ChatTuning {
    pub probe_quiet: Duration,
}

impl Default for ChatTuning {
    fn default() -> Self {
        Self {
            probe_quiet: PROBE_QUIET_DEFAULT,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    Connected,
    CaughtUp { head_seq: u64 },
    Applied,
    Disconnected,
    Presence,
    ServerReset,
    PushRejected,
    StateChanged {
        state: cielon_proto::SubscriptionState,
        error: Option<String>,
    },
    CommentEvent {
        op: String,
        comment: cielon_proto::SessionComment,
    },
    CommentsSync {
        head_seq: u64,
        comments: Vec<cielon_proto::SessionComment>,
    },
    CommentsCached {
        head_seq: u64,
        comments: Vec<cielon_proto::SessionComment>,
    },
    ReactionEvent {
        op: String,
        reaction: cielon_proto::MessageReaction,
    },
    ReactionsSync {
        head_seq: u64,
        reactions: Vec<cielon_proto::MessageReaction>,
    },
    ReactionsCached {
        head_seq: u64,
        reactions: Vec<cielon_proto::MessageReaction>,
    },
    ProposalEvent {
        op: String,
        proposal: cielon_proto::SessionProposal,
        current_room_head_seq: u64,
    },
    ProposalsSync {
        head_seq: u64,
        current_room_head_seq: u64,
        proposals: Vec<cielon_proto::SessionProposal>,
    },
    ProposalsCached {
        head_seq: u64,
        current_room_head_seq: u64,
        proposals: Vec<cielon_proto::SessionProposal>,
    },
    ControlGrantEvent {
        grant: cielon_proto::ControlGrant,
    },
    ControlGrantsSync {
        head_seq: u64,
        supports_control_grants: Option<bool>,
        grants: Vec<cielon_proto::ControlGrant>,
    },
    ControlGrantsCached {
        head_seq: u64,
        supports_control_grants: Option<bool>,
        grants: Vec<cielon_proto::ControlGrant>,
    },
    DriverCommand(cielon_proto::CommandAuthor),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowImportOutcome {
    Applied,
    PendingDependencies,
}

pub trait ChatDocSink: Send + Sync + 'static {
    fn cursor_is_verified(&self) -> bool {
        false
    }
    fn reset_cursor(&self, _cursor: u64) {}

    fn pending_updates(&self) -> Result<Vec<(String, Vec<u8>)>, String> {
        Ok(Vec::new())
    }
    fn persist_update(&self, _batch_id: &str, _bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn on_update_persisted(&self) {}
    fn acknowledge_update(&self, _batch_id: &str) -> Result<(), String> {
        Ok(())
    }
    fn reject_update(&self, _batch_id: &str) -> Result<(), String> {
        Ok(())
    }
    fn park_undurable_updates(&self, _updates: Vec<(String, Vec<u8>)>) {}
    fn resume_after_rejection(&self) {}

    fn apply_row(&self, bytes: &[u8], cursor: u64) -> RowImportOutcome;
    fn apply_replay_row(&self, bytes: &[u8], cursor: u64) -> RowImportOutcome {
        self.apply_row(bytes, cursor)
    }
    fn apply_checkpoint(&self, bytes: &[u8], cursor: u64) -> Result<(), String>;
    fn contains_frontier(&self, frontier: &[u8]) -> bool;
    fn observe_checkpoint_frontier(&self, _frontier: &[u8]) {}
    fn advance_cursor(&self, cursor: u64);

    fn relay_version(&self) -> Option<Vec<u8>> {
        None
    }
    fn relay_lacks(&self, _version: &[u8]) -> bool {
        false
    }
    fn relay_behind(&self, _version: &[u8]) -> bool {
        false
    }
    fn relay_export(&self, _since: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn relay_import(&self, _bytes: &[u8], _history: bool) -> crate::chat_relay::RelayImport {
        crate::chat_relay::RelayImport::Applied
    }
    fn relay_durable(&self) -> bool {
        true
    }
    fn relay_defer_checkpoint(&self) -> bool {
        false
    }
}

pub trait CheckpointFetcher: Send + Sync + 'static {
    fn fetch(&self) -> BoxFuture<'static, Result<Vec<u8>, SyncError>>;
}

pub trait ChatTransport: Send + Sync + 'static {
    fn fetch_rows(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>>;
    fn fetch_rows_fallback(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        self.fetch_rows(after)
    }
    fn push(
        &self,
        batch_id: String,
        bytes: Vec<u8>,
    ) -> BoxFuture<'static, Result<String, SyncError>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatchUpPlan {
    RowsOnly { after: u64 },
    CheckpointThenRows { after: u64 },
}

pub fn plan_catch_up(
    cursor: u64,
    state: &wire::StateHeader,
    frontier_contained: bool,
) -> CatchUpPlan {
    let cursor = if cursor > state.head_seq { 0 } else { cursor };
    if state.checkpoint_size == 0 {
        return CatchUpPlan::RowsOnly { after: cursor };
    }
    if frontier_contained {
        CatchUpPlan::RowsOnly {
            after: cursor.max(state.checkpoint_seq),
        }
    } else {
        CatchUpPlan::CheckpointThenRows {
            after: state.checkpoint_seq,
        }
    }
}

pub struct BinPipe {
    pub tx: mpsc::Sender<Vec<u8>>,
    pub rx: mpsc::Receiver<Vec<u8>>,
    pub close_rx: Option<oneshot::Receiver<crate::socket::CloseInfo>>,
}

impl BinPipe {
    fn take_session_end(&mut self) -> SessionEnd {
        if let Some(mut rx) = self.close_rx.take()
            && let Ok(info) = rx.try_recv()
        {
            if info.code == 4403
                || info.reason == "membership_revoked"
                || info.reason == "org_deleted"
                || info.reason == "access_revoked"
                || info.reason == "chat_deleted"
                || info.reason == "forbidden"
            {
                let detail = if info.reason.is_empty() {
                    format!("ws close {}", info.code)
                } else {
                    format!("ws close {}: {}", info.code, info.reason)
                };
                return SessionEnd::Forbidden(detail);
            }
            let detail = if info.reason.is_empty() {
                format!("ws close {}", info.code)
            } else {
                format!("ws close {}: {}", info.code, info.reason)
            };
            return SessionEnd::Reconnect(detail);
        }
        SessionEnd::Reconnect("websocket closed".into())
    }
}

pub trait BinConnector: Send + Sync + 'static {
    fn connect(&self) -> BoxFuture<'static, Result<BinPipe, SyncError>>;
}

struct WsBinConnector {
    url: Arc<dyn UrlProvider>,
    env: SyncEnv,
}

impl BinConnector for WsBinConnector {
    fn connect(&self) -> BoxFuture<'static, Result<BinPipe, SyncError>> {
        let provider = self.url.clone();
        let budget = self.env.signals.budget().clone();
        Box::pin(async move {
            let stats = budget.stats();
            tracing::debug!(sockets = stats.sockets, socket_limit = stats.socket_limit, socket_waiting = stats.socket_waiting, "chat2 dial: waiting for a socket slot");
            let socket_permit = budget.socket().await?;
            let dial_permit = budget.dial().await?;
            tracing::debug!("chat2 dial: slots held; getting the token");
            let url = provider.url().await?;
            tracing::debug!("chat2 dial: connecting");
            let ws = crate::dial::connect_ws(&url).await.map_err(|e| {
                budget.observe_error(&e);
                if let tokio_tungstenite::tungstenite::Error::Http(resp) = &e {
                    let code = resp.status().as_u16();
                    if code == 401 {
                        return SyncError::Auth(format!("ws http {code}"));
                    }
                    if code == 403 {
                        return SyncError::JoinRefused(format!("ws http {code}"));
                    }
                    if code == 429 || code == 503 {
                        let retry_after = resp
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(crate::types::parse_retry_after);
                        return SyncError::Throttled {
                            message: format!("ws http {code}"),
                            retry_after,
                        };
                    }
                }
                SyncError::WebSocket(e.to_string())
            })?;
            drop(dial_permit);
            tracing::debug!("chat2 dial: connected");
            let (out_tx, out_rx) = mpsc::channel(64);
            let (in_tx, in_rx) = mpsc::channel(64);
            let (close_tx, close_rx) = oneshot::channel();
            tokio::spawn(async move {
                let _socket_permit = socket_permit;
                crate::socket::pump_with_close(
                    ws,
                    out_rx,
                    in_tx,
                    WsMessage::Binary,
                    |frame| match frame {
                        WsMessage::Binary(bytes) => Some(bytes),
                        _ => None,
                    },
                    close_tx,
                )
                .await;
                tracing::debug!("chat2 socket closed; its slot is free");
            });
            Ok(BinPipe {
                tx: out_tx,
                rx: in_rx,
                close_rx: Some(close_rx),
            })
        })
    }
}

#[derive(Clone)]
struct PendingPush {
    batch_id: String,
    bytes: Vec<u8>,
    durable: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct DesiredPresence {
    state: cielon_proto::PresenceState,
    viewport: Option<cielon_proto::PresenceViewport>,
    open_door: Option<bool>,
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

const MAX_TYPING_DRAFT_CHARS: usize = 240;

fn sanitize_typing_draft(raw: &str) -> Option<String> {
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
        } else {
            out.push(ch);
            last_space = false;
        }
        if out.chars().count() >= MAX_TYPING_DRAFT_CHARS {
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn encode_presence_payload(
    viewport: Option<Option<&cielon_proto::PresenceViewport>>,
    pointer: Option<Option<&cielon_proto::PresencePointer>>,
    open_door: Option<bool>,
    typing_draft: Option<Option<&str>>,
) -> Vec<u8> {
    let mut obj = serde_json::Map::new();
    match viewport {
        Some(Some(vp)) => {
            if let Ok(v) = serde_json::to_value(vp) {
                obj.insert("viewport".into(), v);
            }
        }
        Some(None) => {
            obj.insert("viewport".into(), serde_json::Value::Null);
        }
        None => {}
    }
    match pointer {
        Some(Some(ptr)) => {
            if let Ok(v) = serde_json::to_value(ptr) {
                obj.insert("pointer".into(), v);
            }
        }
        Some(None) => {
            obj.insert("pointer".into(), serde_json::Value::Null);
        }
        None => {}
    }
    if let Some(door) = open_door {
        obj.insert("openDoor".into(), serde_json::Value::Bool(door));
    }
    match typing_draft {
        Some(Some(draft)) => {
            if let Some(clean) = sanitize_typing_draft(draft) {
                obj.insert("typingDraft".into(), serde_json::Value::String(clean));
            } else {
                obj.insert("typingDraft".into(), serde_json::Value::Null);
            }
        }
        Some(None) => {
            obj.insert("typingDraft".into(), serde_json::Value::Null);
        }
        None => {}
    }
    if obj.is_empty() {
        Vec::new()
    } else {
        serde_json::to_vec(&serde_json::Value::Object(obj)).unwrap_or_default()
    }
}

const MAX_RAW_PRESENCE_QUEUED: usize = 8;

#[derive(Default)]
struct PresenceOutbox {
    raw: VecDeque<(wire::PresenceOutHeader, Vec<u8>)>,
    structured: Vec<(wire::PresenceOutHeader, Vec<u8>)>,
}

impl PresenceOutbox {
    fn push_raw(&mut self, header: wire::PresenceOutHeader, payload: Vec<u8>) {
        if self.raw.len() >= MAX_RAW_PRESENCE_QUEUED {
            self.raw.pop_front();
        }
        self.raw.push_back((header, payload));
    }

    fn push_structured(&mut self, header: wire::PresenceOutHeader, payload: Vec<u8>) {
        self.structured.push((header, payload));
        if self.structured.len() > 1 {
            let mut iter = self.structured.drain(..);
            if let Some(first) = iter.next() {
                let extra: Vec<_> = iter.collect();
                self.structured = coalesce_presence_burst(first, extra);
            }
        }
    }
}

async fn next_presence_batch(
    outbox: &(Mutex<PresenceOutbox>, Notify),
) -> Vec<(wire::PresenceOutHeader, Vec<u8>)> {
    loop {
        let notified = outbox.1.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let mut frames = Vec::new();
        {
            let mut guard = lock(&outbox.0);
            frames.extend(guard.raw.drain(..));
            if !guard.structured.is_empty() {
                let mut iter = guard.structured.drain(..);
                if let Some(first) = iter.next() {
                    let extra: Vec<_> = iter.collect();
                    frames.extend(coalesce_presence_burst(first, extra));
                }
            }
        }
        if !frames.is_empty() {
            return frames;
        }
        notified.await;
    }
}

fn coalesce_presence_burst(
    first: (wire::PresenceOutHeader, Vec<u8>),
    extra: Vec<(wire::PresenceOutHeader, Vec<u8>)>,
) -> Vec<(wire::PresenceOutHeader, Vec<u8>)> {
    if extra.is_empty() {
        return vec![first];
    }
    let mut raw_passthrough = Vec::new();
    let mut latest_header: Option<wire::PresenceOutHeader> = None;
    let mut merged_payload = serde_json::Map::new();
    let mut saw_left = false;
    let mut saw_draft_clear = false;

    for (hdr, payload) in std::iter::once(first).chain(extra) {
        if hdr.state.is_none() {
            raw_passthrough.push((hdr, payload));
            continue;
        }
        if hdr.state.as_deref() == Some("left") {
            saw_left = true;
            saw_draft_clear = false;
            latest_header = Some(hdr);
            merged_payload.clear();
            continue;
        }
        if saw_left {
            saw_left = false;
            saw_draft_clear = false;
            merged_payload.clear();
        }
        let is_typing = hdr.state.as_deref() == Some("typing");
        let parsed = serde_json::from_slice::<serde_json::Value>(&payload)
            .ok()
            .and_then(|v| match v {
                serde_json::Value::Object(map) => Some(map),
                _ => None,
            });
        if !is_typing {
            if merged_payload.remove("typingDraft").is_some() {
                saw_draft_clear = true;
            }
            if let Some(map) = parsed {
                for (k, v) in map {
                    if k == "typingDraft" {
                        saw_draft_clear = true;
                        continue;
                    }
                    merged_payload.insert(k, v);
                }
            }
        } else {
            let mut has_draft_key = false;
            if let Some(map) = parsed {
                for (k, v) in map {
                    if k == "typingDraft" {
                        has_draft_key = true;
                        if v.is_null() || v == serde_json::Value::Bool(false) {
                            saw_draft_clear = true;
                            merged_payload.insert(k, serde_json::Value::Null);
                        } else {
                            saw_draft_clear = false;
                            merged_payload.insert(k, v);
                        }
                    } else {
                        merged_payload.insert(k, v);
                    }
                }
            }
            if !has_draft_key
                && (merged_payload.remove("typingDraft").is_some() || saw_draft_clear)
            {
                saw_draft_clear = true;
                merged_payload.insert("typingDraft".into(), serde_json::Value::Null);
            }
        }
        latest_header = Some(hdr);
    }

    if let Some(hdr) = latest_header {
        if hdr.state.as_deref() != Some("typing") {
            merged_payload.remove("typingDraft");
        }
        let payload = if saw_left || merged_payload.is_empty() {
            Vec::new()
        } else {
            serde_json::to_vec(&serde_json::Value::Object(merged_payload)).unwrap_or_default()
        };
        raw_passthrough.push((hdr, payload));
    }
    raw_passthrough
}

#[derive(Default, Clone, Copy)]
struct PresenceSeqHw {
    viewport_seq: u64,
    pointer_seq: u64,
    pointer_cleared: bool,
}

#[derive(Default)]
struct Shared {
    cursor: u64,
    caught_up: bool,
    refresh_requested: u64,
    refresh_completed: u64,
    pending: VecDeque<PendingPush>,
    server: Option<wire::StateHeader>,
    retry_at: Option<tokio::time::Instant>,
    quota_blocked: bool,
    gap_repair: bool,
    rows_req_outstanding: bool,
    replaying_gap: bool,
    row_gap_generation: u64,
    http_replay_epoch: u64,
    http_live_epoch: Option<u64>,
    needs_checkpoint: bool,
    causal_gap_generation: u64,
    relay_session: bool,
    relay_parked: bool,
    parked_checkpoint_tried: bool,
    room_frontier: Vec<u8>,
    park_wait: Option<Duration>,
    checkpoint_deferred: bool,
    rejection_epoch: u64,
    rejecting: usize,
    replay_requested: bool,
    closed: bool,
    presence: HashMap<(String, String), cielon_proto::PresenceMember>,
    presence_hw: HashMap<(String, String), PresenceSeqHw>,
    desired_presence: Option<DesiredPresence>,
    connection_state: cielon_proto::SubscriptionState,
    last_error: Option<String>,
    comments: HashMap<String, cielon_proto::SessionComment>,
    comments_head_seq: u64,
    comments_reconciled_seq: u64,
    comments_reconciled: bool,
    reactions: HashMap<(String, String, String), cielon_proto::MessageReaction>,
    reactions_head_seq: u64,
    reactions_reconciled_seq: u64,
    reactions_reconciled: bool,
    proposals: HashMap<String, cielon_proto::SessionProposal>,
    proposals_head_seq: u64,
    proposals_room_head_seq: u64,
    proposals_reconciled_seq: u64,
    proposals_reconciled: bool,
    control_grants: HashMap<String, cielon_proto::ControlGrant>,
    control_grants_head_seq: u64,
    control_grants_reconciled_seq: u64,
    control_grants_reconciled: bool,
    control_grants_supported: Option<bool>,
    command_authors: HashMap<String, cielon_proto::CommandAuthor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueReplayResult {
    Enqueued,
    Deferred,
    StaleEpoch,
}

enum DurablePush {
    Ready,
    Skip,
    Failed,
}

struct RejectionScope<'a> {
    shared: &'a Mutex<Shared>,
    done: &'a Condvar,
    sink: &'a dyn ChatDocSink,
    active: bool,
}

impl<'a> RejectionScope<'a> {
    fn enter(
        shared: &'a Mutex<Shared>,
        done: &'a Condvar,
        sink: &'a dyn ChatDocSink,
    ) -> Option<Self> {
        let mut sh = lock(shared);
        if sh.closed {
            return None;
        }
        sh.rejecting += 1;
        sh.rejection_epoch = sh.rejection_epoch.wrapping_add(1);
        drop(sh);
        Some(Self {
            shared,
            done,
            sink,
            active: true,
        })
    }

    fn finish(mut self, check_frontier: bool) {
        self.active = false;
        let (replay, frontier) = {
            let mut sh = lock(self.shared);
            sh.rejecting = sh.rejecting.saturating_sub(1);
            if sh.rejecting == 0 {
                self.done.notify_all();
                if sh.closed {
                    sh.replay_requested = false;
                    (false, None)
                } else {
                    let replay = std::mem::take(&mut sh.replay_requested);
                    let frontier = (check_frontier && !sh.room_frontier.is_empty())
                        .then(|| sh.room_frontier.clone());
                    (replay, frontier)
                }
            } else {
                (false, None)
            }
        };
        if let Some(frontier) = frontier {
            self.sink.observe_checkpoint_frontier(&frontier);
        }
        if replay {
            self.sink.resume_after_rejection();
        }
    }
}

impl Drop for RejectionScope<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        let replay = {
            let mut sh = lock(self.shared);
            sh.rejecting = sh.rejecting.saturating_sub(1);
            if sh.rejecting == 0 {
                self.done.notify_all();
            }
            !sh.closed && sh.rejecting == 0 && std::mem::take(&mut sh.replay_requested)
        };
        if replay {
            self.sink.resume_after_rejection();
        }
    }
}

fn ensure_durable(
    shared: &Mutex<Shared>,
    sink: &dyn ChatDocSink,
    push: &PendingPush,
) -> DurablePush {
    let mut shared = lock(shared);
    if shared.rejecting > 0 || shared.closed {
        return DurablePush::Skip;
    }
    let Some(pending) = shared
        .pending
        .iter_mut()
        .find(|p| p.batch_id == push.batch_id)
    else {
        return DurablePush::Skip;
    };
    if pending.durable {
        return DurablePush::Ready;
    }
    match sink.persist_update(&pending.batch_id, &pending.bytes) {
        Ok(()) => {
            pending.durable = true;
            drop(shared);
            sink.on_update_persisted();
            DurablePush::Ready
        }
        Err(err) => {
            tracing::error!(%err, "chat2: outbox retry failed");
            DurablePush::Failed
        }
    }
}

fn apply_cursor_amnesty(
    shared: &Mutex<Shared>,
    sink: &dyn ChatDocSink,
    state: &wire::StateHeader,
    done: &std::sync::atomic::AtomicBool,
) {
    use std::sync::atomic::Ordering::Relaxed;
    if done.swap(true, Relaxed) || sink.cursor_is_verified() {
        return;
    }
    let clamp_to = if state.checkpoint_size > 0 {
        state.checkpoint_seq
    } else {
        0
    };
    let mut shared = lock(shared);
    if shared.cursor > clamp_to {
        tracing::info!(
            from = shared.cursor,
            to = clamp_to,
            "chat2: one-time legacy cursor repair"
        );
        sink.reset_cursor(0);
        shared.cursor = clamp_to;
    }
}

fn apply_remote_row(
    shared: &Mutex<Shared>,
    sink: &dyn ChatDocSink,
    bytes: &[u8],
    seq: u64,
    replay: bool,
) {
    let cursor = {
        let mut shared = lock(shared);
        if seq > shared.cursor.saturating_add(1) {
            if !shared.relay_parked {
                shared.gap_repair = true;
                shared.row_gap_generation = shared.row_gap_generation.wrapping_add(1);
            }
            shared.cursor
        } else {
            shared.cursor.max(seq)
        }
    };
    let outcome = if replay {
        sink.apply_replay_row(bytes, cursor)
    } else {
        sink.apply_row(bytes, cursor)
    };
    let mut shared = lock(shared);
    match outcome {
        RowImportOutcome::Applied => {
            shared.cursor = shared.cursor.max(cursor);
            if !shared.relay_parked {
                shared.park_wait = None;
            }
        }
        RowImportOutcome::PendingDependencies
            if shared.parked_checkpoint_tried
                || (shared.relay_session
                    && shared.server.as_ref().is_none_or(|server| server.checkpoint_size == 0)) =>
        {
            shared.relay_parked = true;
            tracing::info!(seq, cursor = shared.cursor, "chat2: row waits on history no checkpoint holds");
        }
        RowImportOutcome::PendingDependencies => {
            shared.parked_checkpoint_tried = true;
            shared.needs_checkpoint = true;
            shared.causal_gap_generation = shared.causal_gap_generation.wrapping_add(1);
            tracing::warn!(
                seq,
                cursor = shared.cursor,
                "chat2: missing causal history; holding cursor and refreshing checkpoint"
            );
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatStatsSnapshot {
    pub connected: bool,
    pub server_known: bool,
    pub cursor: u64,
    pub head_seq: u64,
    pub seq_floor: u64,
    pub checkpoint_seq: u64,
    pub checkpoint_size: u64,
    pub row_count: u64,
    pub row_bytes: u64,
    pub pending_pushes: u64,
    pub rejoins: u64,
    pub disconnects: u64,
    pub rejected: u64,
    pub server_resets: u64,
}

fn permanent_http_rejection_code(err: &SyncError) -> Option<&'static str> {
    match err {
        SyncError::Refused(body) => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
                match v["error"].as_str().or_else(|| v["code"].as_str()) {
                    Some("too_large") => return Some("too_large"),
                    Some("empty") => return Some("empty"),
                    Some("bad_push") => return Some("bad_push"),
                    _ => {}
                }
            }
            if body == "too_large" || body.contains("too_large") || body.contains(" 413") {
                Some("too_large")
            } else if body == "empty" || body.contains("\"empty\"") {
                Some("empty")
            } else if body == "bad_push" || body.contains("bad_push") {
                Some("bad_push")
            } else {
                None
            }
        }
        SyncError::Protocol(msg) => {
            if msg.contains(" 413") || msg.contains("too_large") {
                Some("too_large")
            } else if msg.contains("bad_push") {
                Some("bad_push")
            } else {
                None
            }
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn reject_permanent_batch(
    shared: &Mutex<Shared>,
    rejection_done: &Condvar,
    sink: &dyn ChatDocSink,
    flags: &Flags,
    events: &broadcast::Sender<ChatEvent>,
    env: &SyncEnv,
    code: &str,
    batch_id: &str,
    count_rejected: bool,
) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    if count_rejected {
        flags.rejected.fetch_add(1, Relaxed);
    }
    let Some(scope) = RejectionScope::enter(shared, rejection_done, sink) else {
        return false;
    };
    if let Err(err) = sink.reject_update(batch_id) {
        tracing::error!(%err, "chat2: cannot persist checkpoint obligation");
        return false;
    }
    let (dropped, parked_undurable) = {
        let mut sh = lock(shared);
        sh.rejection_epoch = sh.rejection_epoch.wrapping_add(1);
        let result = if let Some(pos) = sh.pending.iter().position(|p| p.batch_id == batch_id) {
            sh.pending.remove(pos);
            let mut parked = Vec::new();
            while pos < sh.pending.len() {
                if let Some(item) = sh.pending.remove(pos)
                    && !item.durable
                {
                    parked.push((item.batch_id, item.bytes));
                }
            }
            (true, parked)
        } else {
            (false, Vec::new())
        };
        if sh.quota_blocked {
            if sh.pending.is_empty() {
                sh.quota_blocked = false;
            } else {
                sh.retry_at = Some(env.now());
            }
        }
        result
    };
    if !parked_undurable.is_empty() {
        sink.park_undurable_updates(parked_undurable);
    }
    scope.finish(true);
    if dropped {
        tracing::error!(
            code,
            batch_id,
            "chat2: batch permanently rejected — retired from the replay queue"
        );
        let _ = events.send(ChatEvent::PushRejected);
    }
    true
}

pub(crate) fn decode_http_rows_body(body: &[u8]) -> Result<Vec<wire::WireFrame>, SyncError> {
    let mut frames: Vec<wire::WireFrame> = Vec::new();
    let mut off = 0usize;
    while off < body.len() {
        if off + 4 > body.len() {
            return Err(SyncError::Protocol(format!(
                "truncated http rows frame header at offset {off} of {} bytes",
                body.len()
            )));
        }
        let len = u32::from_le_bytes([body[off], body[off + 1], body[off + 2], body[off + 3]])
            as usize;
        off += 4;
        if off.checked_add(len).is_none_or(|end| end > body.len()) {
            return Err(SyncError::Protocol(format!(
                "truncated http rows frame body: declared {len} bytes at offset {off} of {} bytes",
                body.len()
            )));
        }
        let frame = wire::decode(&body[off..off + len]).ok_or_else(|| {
            SyncError::Protocol(format!(
                "unparseable http rows frame of {len} bytes at offset {off}"
            ))
        })?;
        frames.push(frame);
        off += len;
    }
    Ok(frames)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct ChatClient {
    sink: Arc<dyn ChatDocSink>,
    shared: Arc<Mutex<Shared>>,
    rejection_done: Arc<Condvar>,
    events: broadcast::Sender<ChatEvent>,
    shutdown: watch::Sender<bool>,
    nudge: mpsc::Sender<()>,
    probe: mpsc::Sender<()>,
    redial: mpsc::Sender<()>,
    presence_outbox: Arc<(Mutex<PresenceOutbox>, Notify)>,
    ctrl_out: mpsc::Sender<Vec<u8>>,
    flags: Arc<Flags>,
    task: Option<tokio::task::JoinHandle<()>>,
    offline_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    relay: Option<crate::chat_relay::RelayHandle>,
    env: SyncEnv,
}

#[derive(Default)]
struct ThrottleBackoff {
    until: Option<tokio::time::Instant>,
    streak: u32,
}

struct SyncBusyGuard(Arc<std::sync::atomic::AtomicBool>);

impl Drop for SyncBusyGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

#[derive(Default)]
struct Flags {
    connected: std::sync::atomic::AtomicBool,
    rejoins: std::sync::atomic::AtomicU64,
    disconnects: std::sync::atomic::AtomicU64,
    rejected: std::sync::atomic::AtomicU64,
    server_resets: std::sync::atomic::AtomicU64,
    dial_seq: std::sync::atomic::AtomicU64,
    failed_dials: std::sync::atomic::AtomicU64,
    failing_since: Mutex<Option<tokio::time::Instant>>,
    ws_backoff: Mutex<ThrottleBackoff>,
    http_backoff: Mutex<ThrottleBackoff>,
    room_answer: std::sync::atomic::AtomicU8,
    socketless: std::sync::atomic::AtomicBool,
    room_relay_dirty: std::sync::atomic::AtomicBool,
    explicit_read_only: std::sync::atomic::AtomicBool,
    server_read_only: std::sync::atomic::AtomicBool,
    server_frozen: std::sync::atomic::AtomicBool,
    control_grant_writable: std::sync::atomic::AtomicBool,
}

fn state_is_locked(state: &wire::StateHeader) -> bool {
    state.frozen == Some(true)
        || (state.archived == Some(true) && state.role.as_deref() != Some("owner"))
}

fn state_is_read_only(state: &wire::StateHeader) -> bool {
    state_is_locked(state) || state.role.as_deref() == Some("viewer")
}

fn flags_read_only(flags: &Flags) -> bool {
    use std::sync::atomic::Ordering::Acquire;
    if flags.server_frozen.load(Acquire) {
        return true;
    }
    if flags.control_grant_writable.load(Acquire) {
        return false;
    }
    flags.explicit_read_only.load(Acquire) || flags.server_read_only.load(Acquire)
}

fn note_throttle(
    backoff: &Mutex<ThrottleBackoff>,
    retry_after: Option<Duration>,
    now: tokio::time::Instant,
) -> Duration {
    let mut state = lock(backoff);
    let base = retry_after
        .map(|d| d.clamp(HTTP_THROTTLE_MIN, HTTP_THROTTLE_CAP))
        .unwrap_or(HTTP_THROTTLE_BASE);
    let factor = 1u32.checked_shl(state.streak.min(4)).unwrap_or(u32::MAX);
    let wait = base
        .checked_mul(factor)
        .unwrap_or(HTTP_THROTTLE_CAP)
        .min(HTTP_THROTTLE_CAP);
    state.streak = state.streak.saturating_add(1);
    state.until = Some(now + wait);
    wait
}

fn clear_throttle(backoff: &Mutex<ThrottleBackoff>) {
    let mut state = lock(backoff);
    state.streak = 0;
    state.until = None;
}

fn throttle_remaining(backoff: &Mutex<ThrottleBackoff>, now: tokio::time::Instant) -> Duration {
    lock(backoff)
        .until
        .map(|until| until.saturating_duration_since(now))
        .unwrap_or(Duration::ZERO)
}

fn try_claim_offline_sync(
    sync_busy: &Arc<std::sync::atomic::AtomicBool>,
    flags: &Flags,
    now: tokio::time::Instant,
) -> Option<SyncBusyGuard> {
    use std::sync::atomic::Ordering::AcqRel;
    if sync_busy.swap(true, AcqRel) {
        return None;
    }
    let guard = SyncBusyGuard(sync_busy.clone());
    if throttle_remaining(&flags.http_backoff, now) > Duration::ZERO {
        return None;
    }
    Some(guard)
}

const FALLBACK_AFTER_FAILED_DIALS: u64 = 3;
const FALLBACK_AFTER_FAILING_FOR: Duration = Duration::from_secs(30);
const QUEUE_HOLD_WHILE_DIALING: Duration = Duration::from_secs(5);

const ROOM_NO_ANSWER: u8 = 0;
const ROOM_NO_LAYER: u8 = 1;
const ROOM_HAS_LAYER: u8 = 2;

const RELAY_PARK_RECHECK: Duration = Duration::from_secs(5);
const RELAY_PARK_RECHECK_MAX: Duration = Duration::from_secs(300);
const PARKED_REHELLO: Duration = Duration::from_secs(20);

impl ChatClient {
    pub async fn connect(
        url: &str,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
    ) -> Result<Self, SyncError> {
        Self::connect_via(
            Arc::new(StaticUrl(url.to_string())),
            sink,
            fetcher,
            device_id,
            initial_cursor,
        )
        .await
    }

    pub async fn connect_via(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
    ) -> Result<Self, SyncError> {
        let env = SyncEnv::production();
        let connector = Arc::new(WsBinConnector {
            url: provider,
            env: env.clone(),
        });
        Self::connect_with_connector_and_env(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            ChatTuning::default(),
            None,
            None,
            false,
            env,
        )
        .await
    }

    pub async fn connect_via_transport(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        transport: Arc<dyn ChatTransport>,
    ) -> Result<Self, SyncError> {
        Self::connect_via_relay(provider, sink, fetcher, device_id, initial_cursor, transport, None).await
    }

    pub async fn connect_via_relay(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        transport: Arc<dyn ChatTransport>,
        relay: Option<crate::chat_relay::RelayHandle>,
    ) -> Result<Self, SyncError> {
        Self::connect_via_relay_with_options(
            provider,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            transport,
            relay,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn connect_via_relay_with_options(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        transport: Arc<dyn ChatTransport>,
        relay: Option<crate::chat_relay::RelayHandle>,
        read_only: bool,
    ) -> Result<Self, SyncError> {
        Self::connect_via_relay_with_env(
            provider,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            transport,
            relay,
            read_only,
            SyncEnv::production(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn connect_via_relay_with_env(
        provider: Arc<dyn UrlProvider>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        transport: Arc<dyn ChatTransport>,
        relay: Option<crate::chat_relay::RelayHandle>,
        read_only: bool,
        env: SyncEnv,
    ) -> Result<Self, SyncError> {
        let connector = Arc::new(WsBinConnector {
            url: provider,
            env: env.clone(),
        });
        Self::connect_with_connector_and_env(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            ChatTuning::default(),
            Some(transport),
            relay,
            read_only,
            env,
        )
        .await
    }

    #[allow(dead_code)]
    pub(crate) async fn connect_with_tuned(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
    ) -> Result<Self, SyncError> {
        Self::connect_with_connector_and_env(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            None,
            None,
            false,
            SyncEnv::production(),
        )
        .await
    }

    #[allow(dead_code)]
    pub(crate) async fn connect_with_transport(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
    ) -> Result<Self, SyncError> {
        Self::connect_with_connector_and_env(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            None,
            false,
            SyncEnv::production(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments, dead_code)]
    pub(crate) async fn connect_full(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        relay: Option<crate::chat_relay::RelayHandle>,
    ) -> Result<Self, SyncError> {
        Self::connect_with_connector_and_env(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            relay,
            false,
            SyncEnv::production(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments, dead_code)]
    pub(crate) async fn connect_full_with_read_only(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        relay: Option<crate::chat_relay::RelayHandle>,
        initial_read_only: bool,
    ) -> Result<Self, SyncError> {
        Self::connect_with_connector_and_env(
            connector,
            sink,
            fetcher,
            device_id,
            initial_cursor,
            tuning,
            transport,
            relay,
            initial_read_only,
            SyncEnv::production(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn connect_with_connector_and_env(
        connector: Arc<dyn BinConnector>,
        sink: Arc<dyn ChatDocSink>,
        fetcher: Arc<dyn CheckpointFetcher>,
        device_id: &str,
        initial_cursor: u64,
        tuning: ChatTuning,
        transport: Option<Arc<dyn ChatTransport>>,
        relay: Option<crate::chat_relay::RelayHandle>,
        initial_read_only: bool,
        env: SyncEnv,
    ) -> Result<Self, SyncError> {
        let (events, _) = broadcast::channel(256);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (ready_tx, ready_rx) = oneshot::channel();
        let (nudge_tx, nudge_rx) = mpsc::channel(1);
        let (probe_tx, probe_rx) = mpsc::channel(1);
        let (redial_tx, redial_rx) = mpsc::channel(1);
        let presence_outbox = Arc::new((Mutex::new(PresenceOutbox::default()), Notify::new()));
        let (ctrl_tx, ctrl_rx) = mpsc::channel(128);
        let shared = Arc::new(Mutex::new(Shared {
            cursor: initial_cursor,
            pending: sink
                .pending_updates()
                .map_err(SyncError::Protocol)?
                .into_iter()
                .map(|(batch_id, bytes)| PendingPush {
                    batch_id,
                    bytes,
                    durable: true,
                })
                .collect(),
            ..Shared::default()
        }));
        let flags = Arc::new(Flags::default());
        flags
            .explicit_read_only
            .store(initial_read_only, std::sync::atomic::Ordering::Release);
        let offline_task = Arc::new(Mutex::new(None));
        let rejection_done = Arc::new(Condvar::new());

        let actor = Actor {
            shared: shared.clone(),
            rejection_done: rejection_done.clone(),
            sink: sink.clone(),
            fetcher,
            device_id: device_id.to_string(),
            connector,
            tuning,
            events: events.clone(),
            shutdown: shutdown_rx,
            nudge: nudge_tx.clone(),
            nudge_rx,
            probe_rx,
            redial_rx,
            presence_outbox: presence_outbox.clone(),
            ctrl_rx,
            flags: flags.clone(),
            resumed: false,
            cursor_amnesty_done: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            transport,
            offline_task: offline_task.clone(),
            sync_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            checkpoint_gate: Arc::new(tokio::sync::Mutex::new(())),
            relay: relay.clone(),
            env: env.clone(),
        };
        let task = tokio::spawn(actor.run(ready_tx));

        let client = Self {
            sink,
            shared,
            rejection_done,
            events,
            shutdown: shutdown_tx,
            nudge: nudge_tx,
            probe: probe_tx,
            redial: redial_tx,
            presence_outbox,
            ctrl_out: ctrl_tx,
            flags,
            task: Some(task),
            offline_task,
            relay,
            env,
        };
        match ready_rx.await {
            Ok(Ok(())) => Ok(client),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(SyncError::Closed),
        }
    }

    pub fn events(&self) -> broadcast::Receiver<ChatEvent> {
        self.events.subscribe()
    }

    pub fn relay_room(&self) -> bool {
        self.relay_answer() == Some(true)
    }

    pub fn relay_answer(&self) -> Option<bool> {
        match self.flags.room_answer.load(std::sync::atomic::Ordering::Acquire) {
            ROOM_HAS_LAYER => Some(true),
            ROOM_NO_LAYER => Some(false),
            _ => None,
        }
    }

    pub fn room_relay_dirty(&self) -> bool {
        self.flags.room_relay_dirty.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn checkpoint_deferred(&self) -> bool {
        lock(&self.shared).checkpoint_deferred
    }

    pub fn read_deferred_checkpoint(&self) {
        let mut shared = lock(&self.shared);
        if !std::mem::take(&mut shared.checkpoint_deferred)
            || self.sink.contains_frontier(&shared.room_frontier)
        {
            return;
        }
        shared.needs_checkpoint = true;
        shared.causal_gap_generation = shared.causal_gap_generation.wrapping_add(1);
        drop(shared);
        self.redial();
    }

    pub fn socketless(&self) -> bool {
        self.flags.socketless.load(std::sync::atomic::Ordering::Acquire)
    }

    fn queue_read_settled(&self) -> bool {
        let Some(relay) = &self.relay else {
            return true;
        };
        match self.relay_answer() {
            Some(true) => relay.queue_settled(),
            Some(false) => true,
            None => self.socketless(),
        }
    }

    pub fn set_queue_pushes(&self, queue: bool) {
        if let Some(relay) = &self.relay {
            relay.set_queue_pushes(queue);
        }
    }

    pub fn enqueue_update(&self, bytes: Vec<u8>) {
        self.enqueue_batch(self.env.entropy.uuid_v4(), bytes);
    }

    pub fn enqueue_batch(&self, batch_id: String, bytes: Vec<u8>) {
        let durable = match self.sink.persist_update(&batch_id, &bytes) {
            Ok(()) => true,
            Err(err) => {
                tracing::error!(%err, "chat2: outbox write failed; retaining batch for retry");
                false
            }
        };
        self.enqueue_batch_with_durability(batch_id, bytes, durable);
    }

    pub fn enqueue_batch_with_durability(&self, batch_id: String, bytes: Vec<u8>, durable: bool) {
        if bytes.len() > MAX_PUSH_BYTES {
            use std::sync::atomic::Ordering::Relaxed;
            tracing::error!(
                bytes = bytes.len(),
                "chat2: update exceeds the row cap; not queued (post-strip \
                 updates are KB-scale — this is an upstream bug)"
            );
            self.flags.rejected.fetch_add(1, Relaxed);
            let Some(scope) = RejectionScope::enter(
                &self.shared,
                &self.rejection_done,
                self.sink.as_ref(),
            ) else {
                return;
            };
            let _ = self.sink.reject_update(&batch_id);
            {
                let mut shared = lock(&self.shared);
                shared.rejection_epoch = shared.rejection_epoch.wrapping_add(1);
            }
            scope.finish(true);
            let _ = self.events.send(ChatEvent::PushRejected);
            return;
        }
        {
            let mut shared = lock(&self.shared);
            if !shared.pending.iter().any(|p| p.batch_id == batch_id) {
                shared.pending.push_back(PendingPush {
                    batch_id,
                    bytes,
                    durable,
                });
            }
        }
        let _ = self.nudge.try_send(());
    }

    pub fn rejection_epoch(&self) -> u64 {
        lock(&self.shared).rejection_epoch
    }

    pub fn flush_undurable(&self) -> bool {
        let mut shared = lock(&self.shared);
        if shared.closed {
            return false;
        }
        if shared.rejecting > 0 {
            shared.replay_requested = true;
            return false;
        }
        for pending in &mut shared.pending {
            if pending.durable {
                continue;
            }
            match self.sink.persist_update(&pending.batch_id, &pending.bytes) {
                Ok(()) => pending.durable = true,
                Err(err) => {
                    tracing::error!(%err, "chat2: outbox retry failed");
                    return false;
                }
            }
        }
        true
    }

    pub fn take_undurable_on_teardown(&self) -> Vec<(String, Vec<u8>)> {
        let _ = self.shutdown.send(true);
        let mut shared = lock(&self.shared);
        shared.closed = true;
        while shared.rejecting > 0 {
            shared = self
                .rejection_done
                .wait(shared)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let mut undurable = Vec::new();
        let mut idx = 0;
        while idx < shared.pending.len() {
            if !shared.pending[idx].durable {
                if let Some(item) = shared.pending.remove(idx) {
                    undurable.push((item.batch_id, item.bytes));
                }
            } else {
                idx += 1;
            }
        }
        undurable
    }

    pub fn enqueue_replay_prefix(
        &self,
        expected_epoch: u64,
        updates: Vec<(String, Vec<u8>)>,
    ) -> EnqueueReplayResult {
        self.enqueue_replay_with_undurable(expected_epoch, updates, Vec::new())
    }

    pub fn enqueue_live_undurable(
        &self,
        expected_epoch: u64,
        batch_id: String,
        bytes: Vec<u8>,
    ) -> EnqueueReplayResult {
        self.enqueue_replay_with_undurable(expected_epoch, Vec::new(), vec![(batch_id, bytes)])
    }

    pub fn enqueue_replay_with_undurable(
        &self,
        expected_epoch: u64,
        durable_updates: Vec<(String, Vec<u8>)>,
        undurable_updates: Vec<(String, Vec<u8>)>,
    ) -> EnqueueReplayResult {
        let mut shared = lock(&self.shared);
        if shared.closed {
            return EnqueueReplayResult::Deferred;
        }
        if shared.rejecting > 0 {
            shared.replay_requested = true;
            return EnqueueReplayResult::Deferred;
        }
        if shared.rejection_epoch != expected_epoch {
            return EnqueueReplayResult::StaleEpoch;
        }
        if durable_updates.iter().any(|(_, b)| b.len() > MAX_PUSH_BYTES)
            || undurable_updates
                .iter()
                .any(|(_, b)| b.len() > MAX_PUSH_BYTES)
        {
            return EnqueueReplayResult::StaleEpoch;
        }
        let mut added = false;
        for (batch_id, bytes) in durable_updates {
            if !shared.pending.iter().any(|p| p.batch_id == batch_id) {
                shared.pending.push_back(PendingPush {
                    batch_id,
                    bytes,
                    durable: true,
                });
                added = true;
            }
        }
        for (batch_id, bytes) in undurable_updates {
            if !shared.pending.iter().any(|p| p.batch_id == batch_id) {
                shared.pending.push_back(PendingPush {
                    batch_id,
                    bytes,
                    durable: false,
                });
                added = true;
            }
        }
        drop(shared);
        if added {
            let _ = self.nudge.try_send(());
        }
        EnqueueReplayResult::Enqueued
    }

    pub fn notify_checkpoint_needed(&self) {
        let _ = self.events.send(ChatEvent::PushRejected);
    }

    pub fn set_read_only(&self, read_only: bool) {
        let was_ro = flags_read_only(&self.flags);
        self.flags
            .explicit_read_only
            .store(read_only, std::sync::atomic::Ordering::Release);
        if was_ro
            && !flags_read_only(&self.flags)
            && !lock(&self.shared).pending.is_empty()
        {
            let _ = self.nudge.try_send(());
        }
    }

    pub fn set_control_grant_writable(&self, writable: bool) {
        let was_ro = flags_read_only(&self.flags);
        self.flags
            .control_grant_writable
            .store(writable, std::sync::atomic::Ordering::Release);
        if was_ro
            && !flags_read_only(&self.flags)
            && !lock(&self.shared).pending.is_empty()
        {
            let _ = self.nudge.try_send(());
        }
    }

    pub fn is_read_only(&self) -> bool {
        flags_read_only(&self.flags)
    }

    pub fn connection_state(&self) -> (cielon_proto::SubscriptionState, Option<String>) {
        let shared = lock(&self.shared);
        (shared.connection_state, shared.last_error.clone())
    }

    pub fn send_presence(&self, at: i64, payload: Vec<u8>) {
        lock(&self.presence_outbox.0)
            .push_raw(wire::PresenceOutHeader { at, state: None }, payload);
        self.presence_outbox.1.notify_one();
    }

    pub fn send_presence_state(&self, state: cielon_proto::PresenceState) {
        self.send_presence_update(state, None, None);
    }

    /// Sends a structured presence update.
    /// - `viewport`: `None` preserves existing viewport, `Some(None)` clears it, `Some(Some(vp))` sets it.
    /// - `pointer`: `None` omits pointer, `Some(None)` clears active pointer, `Some(Some(ptr))` emits transient pointer.
    pub fn send_presence_update(
        &self,
        state: cielon_proto::PresenceState,
        viewport: Option<Option<cielon_proto::PresenceViewport>>,
        pointer: Option<Option<cielon_proto::PresencePointer>>,
    ) {
        self.send_presence_update_with_door(state, viewport, pointer, None);
    }

    pub fn send_presence_update_with_door(
        &self,
        state: cielon_proto::PresenceState,
        viewport: Option<Option<cielon_proto::PresenceViewport>>,
        pointer: Option<Option<cielon_proto::PresencePointer>>,
        open_door: Option<bool>,
    ) {
        self.send_presence_update_full(state, viewport, pointer, open_door, None);
    }

    pub fn send_presence_update_full(
        &self,
        state: cielon_proto::PresenceState,
        viewport: Option<Option<cielon_proto::PresenceViewport>>,
        pointer: Option<Option<cielon_proto::PresencePointer>>,
        open_door: Option<bool>,
        typing_draft: Option<Option<String>>,
    ) {
        let clear_viewport = matches!(viewport, Some(None));
        let (desired_viewport, desired_open_door) = {
            let mut shared = lock(&self.shared);
            if state == cielon_proto::PresenceState::Left {
                shared.desired_presence = None;
                (None, None)
            } else {
                let next_vp = match viewport {
                    Some(vp) => vp,
                    None => shared.desired_presence.as_ref().and_then(|d| d.viewport.clone()),
                };
                let next_door = match open_door {
                    Some(true) => Some(true),
                    Some(false) => None,
                    None => shared.desired_presence.as_ref().and_then(|d| d.open_door),
                };
                shared.desired_presence = Some(DesiredPresence {
                    state,
                    viewport: next_vp.clone(),
                    open_door: next_door,
                });
                (next_vp, next_door)
            }
        };
        let at = self.env.wall_ms();
        let payload = if state == cielon_proto::PresenceState::Left {
            Vec::new()
        } else {
            let vp_for_wire = match desired_viewport.as_ref() {
                Some(vp) => Some(Some(vp)),
                None if clear_viewport => Some(None),
                None => None,
            };
            let ptr_for_wire = pointer.as_ref().map(|opt| opt.as_ref());
            let door_for_wire = Some(desired_open_door.unwrap_or(false));
            let draft_for_wire = if state != cielon_proto::PresenceState::Typing {
                None
            } else {
                match typing_draft.as_ref() {
                    Some(Some(draft)) => Some(Some(draft.as_str())),
                    Some(None) | None => Some(None),
                }
            };
            encode_presence_payload(vp_for_wire, ptr_for_wire, door_for_wire, draft_for_wire)
        };
        lock(&self.presence_outbox.0).push_structured(
            wire::PresenceOutHeader {
                at,
                state: Some(state.as_str().to_string()),
            },
            payload,
        );
        self.presence_outbox.1.notify_one();
    }

    pub fn presence_snapshot(&self) -> Vec<cielon_proto::PresenceMember> {
        let now = self.env.wall_ms();
        let shared = lock(&self.shared);
        let mut members: Vec<_> = shared
            .presence
            .values()
            .cloned()
            .map(|mut m| {
                if m.pointer.as_ref().is_some_and(|p| p.expires_at <= 0 || p.expires_at <= now) {
                    m.pointer = None;
                }
                m
            })
            .collect();
        members.sort_by(|a, b| {
            a.user_id
                .cmp(&b.user_id)
                .then_with(|| a.device_id.cmp(&b.device_id))
        });
        members
    }

    pub fn post_comment(
        &self,
        body: impl Into<String>,
        reply_to_message_id: Option<String>,
        mentions: Vec<String>,
    ) -> Result<(), SyncError> {
        let client_id = self.env.entropy.uuid_v4();
        let payload = serde_json::to_vec(&wire::CommentPostPayload {
            body: body.into(),
            reply_to_message_id,
            mentions,
            anchor: None,
        })
        .map_err(|err| SyncError::Protocol(err.to_string()))?;
        let frame = wire::encode(
            frame_type::COMMENT_POST,
            &wire::CommentPostHeader {
                client_id: Some(client_id),
                op: Some("add".to_string()),
            },
            &payload,
        );
        self.ctrl_out.try_send(frame).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => {
                SyncError::Protocol("outbound comment queue full".into())
            }
            mpsc::error::TrySendError::Closed(_) => SyncError::Closed,
        })
    }

    pub fn request_comments(&self, after_seq: u64) -> Result<(), SyncError> {
        let frame = wire::encode(
            frame_type::COMMENTS_SYNC,
            &wire::CommentsSyncReqHeader { after_seq },
            &[],
        );
        self.ctrl_out.try_send(frame).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => {
                SyncError::Protocol("outbound comment queue full".into())
            }
            mpsc::error::TrySendError::Closed(_) => SyncError::Closed,
        })
    }

    pub fn comments_snapshot(&self) -> (u64, Vec<cielon_proto::SessionComment>) {
        let shared = lock(&self.shared);
        let mut comments: Vec<_> = shared.comments.values().cloned().collect();
        comments.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        (shared.comments_head_seq, comments)
    }

    pub fn comments_reconciled_seq(&self) -> u64 {
        lock(&self.shared).comments_reconciled_seq
    }

    pub fn comments_reconciled(&self) -> bool {
        lock(&self.shared).comments_reconciled
    }

    pub fn merge_comments(&self, head_seq: u64, comments: Vec<cielon_proto::SessionComment>) {
        self.merge_comments_inner(head_seq, comments, false);
    }

    pub fn merge_reconciled_comments(
        &self,
        head_seq: u64,
        comments: Vec<cielon_proto::SessionComment>,
    ) {
        self.merge_comments_inner(head_seq, comments, true);
    }

    fn merge_comments_inner(
        &self,
        head_seq: u64,
        comments: Vec<cielon_proto::SessionComment>,
        reconciled: bool,
    ) {
        if comments.is_empty() && head_seq == 0 && !reconciled {
            return;
        }
        let mut accepted = Vec::new();
        let mut shared = lock(&self.shared);
        if head_seq > shared.comments_head_seq {
            shared.comments_head_seq = head_seq;
        }
        if reconciled {
            shared.comments_reconciled = true;
            shared.comments_reconciled_seq = shared.comments_reconciled_seq.max(head_seq);
        }
        for comment in comments {
            let watermark = comment.watermark();
            shared.comments_head_seq = shared.comments_head_seq.max(watermark);
            if reconciled {
                shared.comments_reconciled_seq = shared.comments_reconciled_seq.max(watermark);
            }
            if let Some(merged) = cielon_proto::merge_session_comment(
                shared.comments.get(&comment.id),
                comment,
            ) {
                shared.comments.insert(merged.id.clone(), merged.clone());
                accepted.push(merged);
            }
        }
        let merged_head = shared.comments_head_seq;
        drop(shared);
        if !accepted.is_empty() {
            let ev = if reconciled {
                ChatEvent::CommentsSync {
                    head_seq: merged_head,
                    comments: accepted,
                }
            } else {
                ChatEvent::CommentsCached {
                    head_seq: merged_head,
                    comments: accepted,
                }
            };
            let _ = self.events.send(ev);
        }
    }

    pub fn request_reactions(&self, after_seq: u64) -> Result<(), SyncError> {
        let frame = wire::encode(
            frame_type::REACTIONS_SYNC,
            &wire::ReactionsSyncReqHeader { after_seq },
            &[],
        );
        self.ctrl_out.try_send(frame).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => {
                SyncError::Protocol("outbound reaction queue full".into())
            }
            mpsc::error::TrySendError::Closed(_) => SyncError::Closed,
        })
    }

    pub fn reactions_snapshot(&self) -> (u64, Vec<cielon_proto::MessageReaction>) {
        let shared = lock(&self.shared);
        let mut reactions: Vec<_> = shared.reactions.values().cloned().collect();
        reactions.sort_by(|a, b| {
            a.seq
                .cmp(&b.seq)
                .then_with(|| a.message_id.cmp(&b.message_id))
                .then_with(|| a.user_id.cmp(&b.user_id))
                .then_with(|| a.emoji.cmp(&b.emoji))
        });
        (shared.reactions_head_seq, reactions)
    }

    pub fn reactions_reconciled_seq(&self) -> u64 {
        lock(&self.shared).reactions_reconciled_seq
    }

    pub fn reactions_reconciled(&self) -> bool {
        lock(&self.shared).reactions_reconciled
    }

    pub fn merge_reactions(&self, head_seq: u64, reactions: Vec<cielon_proto::MessageReaction>) {
        self.merge_reactions_inner(head_seq, reactions, false);
    }

    pub fn merge_reconciled_reactions(
        &self,
        head_seq: u64,
        reactions: Vec<cielon_proto::MessageReaction>,
    ) {
        self.merge_reactions_inner(head_seq, reactions, true);
    }

    fn merge_reactions_inner(
        &self,
        head_seq: u64,
        reactions: Vec<cielon_proto::MessageReaction>,
        reconciled: bool,
    ) {
        if reactions.is_empty() && head_seq == 0 && !reconciled {
            return;
        }
        let mut accepted = Vec::new();
        let mut shared = lock(&self.shared);
        if head_seq > shared.reactions_head_seq {
            shared.reactions_head_seq = head_seq;
        }
        if reconciled {
            shared.reactions_reconciled = true;
            shared.reactions_reconciled_seq = shared.reactions_reconciled_seq.max(head_seq);
        }
        for reaction in reactions {
            let watermark = reaction.watermark();
            shared.reactions_head_seq = shared.reactions_head_seq.max(watermark);
            if reconciled {
                shared.reactions_reconciled_seq = shared.reactions_reconciled_seq.max(watermark);
            }
            let key = reaction.key();
            if let Some(merged) =
                cielon_proto::merge_message_reaction(shared.reactions.get(&key), reaction)
            {
                shared.reactions.insert(key, merged.clone());
                accepted.push(merged);
            }
        }
        let merged_head = shared.reactions_head_seq;
        drop(shared);
        if !accepted.is_empty() {
            let ev = if reconciled {
                ChatEvent::ReactionsSync {
                    head_seq: merged_head,
                    reactions: accepted,
                }
            } else {
                ChatEvent::ReactionsCached {
                    head_seq: merged_head,
                    reactions: accepted,
                }
            };
            let _ = self.events.send(ev);
        }
    }

    pub fn request_proposals(&self, after_seq: u64) -> Result<(), SyncError> {
        let frame = wire::encode(
            frame_type::PROPOSALS_SYNC,
            &wire::ProposalsSyncReqHeader { after_seq },
            &[],
        );
        self.ctrl_out.try_send(frame).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => {
                SyncError::Protocol("outbound proposal queue full".into())
            }
            mpsc::error::TrySendError::Closed(_) => SyncError::Closed,
        })
    }

    pub fn proposals_snapshot(&self) -> (u64, u64, Vec<cielon_proto::SessionProposal>) {
        let shared = lock(&self.shared);
        let mut proposals: Vec<_> = shared.proposals.values().cloned().collect();
        proposals.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        let room_head = shared
            .proposals_room_head_seq
            .max(shared.server.as_ref().map_or(0, |s| s.head_seq))
            .max(shared.cursor);
        (shared.proposals_head_seq, room_head, proposals)
    }

    pub fn proposals_reconciled_seq(&self) -> u64 {
        lock(&self.shared).proposals_reconciled_seq
    }

    pub fn proposals_reconciled(&self) -> bool {
        lock(&self.shared).proposals_reconciled
    }

    pub fn merge_proposals(
        &self,
        head_seq: u64,
        current_room_head_seq: u64,
        proposals: Vec<cielon_proto::SessionProposal>,
    ) {
        self.merge_proposals_inner(head_seq, current_room_head_seq, proposals, false);
    }

    pub fn merge_reconciled_proposals(
        &self,
        head_seq: u64,
        current_room_head_seq: u64,
        proposals: Vec<cielon_proto::SessionProposal>,
    ) {
        self.merge_proposals_inner(head_seq, current_room_head_seq, proposals, true);
    }

    fn merge_proposals_inner(
        &self,
        head_seq: u64,
        current_room_head_seq: u64,
        proposals: Vec<cielon_proto::SessionProposal>,
        reconciled: bool,
    ) {
        if proposals.is_empty() && head_seq == 0 && current_room_head_seq == 0 && !reconciled {
            return;
        }
        let mut accepted = Vec::new();
        let mut shared = lock(&self.shared);
        let prev_room_head = shared.proposals_room_head_seq;
        if head_seq > shared.proposals_head_seq {
            shared.proposals_head_seq = head_seq;
        }
        if current_room_head_seq > shared.proposals_room_head_seq {
            shared.proposals_room_head_seq = current_room_head_seq;
        }
        if reconciled {
            shared.proposals_reconciled = true;
            shared.proposals_reconciled_seq = shared.proposals_reconciled_seq.max(head_seq);
        }
        for proposal in proposals {
            let watermark = proposal.watermark();
            shared.proposals_head_seq = shared.proposals_head_seq.max(watermark);
            if reconciled {
                shared.proposals_reconciled_seq = shared.proposals_reconciled_seq.max(watermark);
            }
            let id = proposal.id.clone();
            if let Some(merged) =
                cielon_proto::merge_session_proposal(shared.proposals.get(&id), proposal)
            {
                shared.proposals.insert(id, merged.clone());
                accepted.push(merged);
            }
        }
        let merged_head = shared.proposals_head_seq;
        let merged_room_head = shared
            .proposals_room_head_seq
            .max(shared.server.as_ref().map_or(0, |s| s.head_seq))
            .max(shared.cursor);
        let room_head_advanced = shared.proposals_room_head_seq > prev_room_head;
        drop(shared);
        if !accepted.is_empty() || room_head_advanced {
            let ev = if reconciled {
                ChatEvent::ProposalsSync {
                    head_seq: merged_head,
                    current_room_head_seq: merged_room_head,
                    proposals: accepted,
                }
            } else {
                ChatEvent::ProposalsCached {
                    head_seq: merged_head,
                    current_room_head_seq: merged_room_head,
                    proposals: accepted,
                }
            };
            let _ = self.events.send(ev);
        }
    }

    pub fn request_control_grants(&self, after_seq: u64) -> Result<(), SyncError> {
        let frame = wire::encode(
            frame_type::CONTROL_GRANTS_SYNC,
            &wire::ControlGrantsSyncReqHeader { after_seq },
            &[],
        );
        self.ctrl_out.try_send(frame).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => {
                SyncError::Protocol("outbound control grant queue full".into())
            }
            mpsc::error::TrySendError::Closed(_) => SyncError::Closed,
        })
    }

    pub fn control_grants_snapshot(&self) -> (u64, Option<bool>, Vec<cielon_proto::ControlGrant>) {
        let shared = lock(&self.shared);
        let mut grants: Vec<_> = shared.control_grants.values().cloned().collect();
        grants.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        (
            shared.control_grants_head_seq,
            shared.control_grants_supported,
            grants,
        )
    }

    pub fn control_grants_reconciled_seq(&self) -> u64 {
        lock(&self.shared).control_grants_reconciled_seq
    }

    pub fn control_grants_reconciled(&self) -> bool {
        lock(&self.shared).control_grants_reconciled
    }

    pub fn merge_control_grants(
        &self,
        head_seq: u64,
        supports_control_grants: Option<bool>,
        grants: Vec<cielon_proto::ControlGrant>,
    ) {
        self.merge_control_grants_inner(head_seq, supports_control_grants, grants, false);
    }

    pub fn merge_reconciled_control_grants(
        &self,
        head_seq: u64,
        supports_control_grants: Option<bool>,
        grants: Vec<cielon_proto::ControlGrant>,
    ) {
        self.merge_control_grants_inner(head_seq, supports_control_grants, grants, true);
    }

    fn merge_control_grants_inner(
        &self,
        head_seq: u64,
        supports_control_grants: Option<bool>,
        grants: Vec<cielon_proto::ControlGrant>,
        reconciled: bool,
    ) {
        if grants.is_empty() && head_seq == 0 && supports_control_grants.is_none() && !reconciled {
            return;
        }
        let mut accepted = Vec::new();
        let mut shared = lock(&self.shared);
        let prev_supported = shared.control_grants_supported;
        if head_seq > shared.control_grants_head_seq {
            shared.control_grants_head_seq = head_seq;
        }
        if supports_control_grants.is_some() {
            shared.control_grants_supported = supports_control_grants;
        }
        if reconciled {
            shared.control_grants_reconciled = true;
            shared.control_grants_reconciled_seq =
                shared.control_grants_reconciled_seq.max(head_seq);
        }
        for grant in grants {
            let watermark = grant.watermark();
            shared.control_grants_head_seq = shared.control_grants_head_seq.max(watermark);
            if reconciled {
                shared.control_grants_reconciled_seq =
                    shared.control_grants_reconciled_seq.max(watermark);
            }
            let id = grant.id.clone();
            if let Some(merged) =
                cielon_proto::merge_control_grant(shared.control_grants.get(&id), grant)
            {
                shared.control_grants.insert(id, merged.clone());
                accepted.push(merged);
            }
        }
        let merged_head = shared.control_grants_head_seq;
        let merged_supported = shared.control_grants_supported;
        let supported_changed = merged_supported != prev_supported;
        drop(shared);
        if !accepted.is_empty() || supported_changed || reconciled {
            let ev = if reconciled {
                ChatEvent::ControlGrantsSync {
                    head_seq: merged_head,
                    supports_control_grants: merged_supported,
                    grants: accepted,
                }
            } else {
                ChatEvent::ControlGrantsCached {
                    head_seq: merged_head,
                    supports_control_grants: merged_supported,
                    grants: accepted,
                }
            };
            let _ = self.events.send(ev);
        }
    }

    pub fn send_driver_cmd(&self, command_id: &str) -> Result<(), SyncError> {
        self.send_driver_cmd_with_kind(command_id, None)
    }

    pub fn send_driver_cmd_with_kind(
        &self,
        command_id: &str,
        command_kind: Option<cielon_proto::CommandAuthorKind>,
    ) -> Result<(), SyncError> {
        if self.is_read_only() {
            return Err(SyncError::Refused("read-only".into()));
        }
        let header = wire::DriverCmdHeader {
            command_id: command_id.to_string(),
            command_kind,
        };
        let payload =
            serde_json::to_vec(&header).map_err(|err| SyncError::Protocol(err.to_string()))?;
        let frame = wire::encode(frame_type::DRIVER_CMD, &header, &payload);
        self.ctrl_out.try_send(frame).map_err(|err| match err {
            mpsc::error::TrySendError::Full(_) => {
                SyncError::Protocol("outbound command author queue full".into())
            }
            mpsc::error::TrySendError::Closed(_) => SyncError::Closed,
        })
    }

    pub fn command_author(&self, command_id: &str) -> Option<cielon_proto::CommandAuthor> {
        lock(&self.shared).command_authors.get(command_id).cloned()
    }

    pub fn probe(&self) {
        let mut shared = lock(&self.shared);
        shared.http_replay_epoch = shared.http_replay_epoch.wrapping_add(1);
        drop(shared);
        let _ = self.probe.try_send(());
    }

    pub fn request_catch_up(&self) -> u64 {
        let mut shared = lock(&self.shared);
        shared.refresh_requested += 1;
        let ticket = shared.refresh_requested;
        drop(shared);
        let _ = self.probe.try_send(());
        if let Some(relay) = &self.relay {
            relay.read_queue();
        }
        ticket
    }

    pub fn catch_up_completed(&self, ticket: u64) -> bool {
        let shared = lock(&self.shared);
        shared.refresh_completed >= ticket
            && shared.caught_up
            && !shared.needs_checkpoint
            && !shared.gap_repair
            && self.queue_read_settled()
    }

    pub fn redial(&self) {
        let _ = self.redial.try_send(());
    }

    pub fn refresh_checkpoint(&self) {
        let mut shared = lock(&self.shared);
        shared.needs_checkpoint = true;
        shared.causal_gap_generation = shared.causal_gap_generation.wrapping_add(1);
        drop(shared);
        self.redial();
    }

    pub fn note_checkpoint(&self, seq_covered: u64, size: u64) {
        let mut shared = lock(&self.shared);
        if let Some(server) = &mut shared.server {
            server.checkpoint_seq = seq_covered;
            server.checkpoint_size = size;
            server.seq_floor = seq_covered;
            server.row_count = 0;
            server.row_bytes = 0;
        }
    }

    pub fn delivery_live(&self) -> bool {
        let shared = lock(&self.shared);
        shared.caught_up
            && !shared.needs_checkpoint
            && !shared.gap_repair
            && (self
                .flags
                .connected
                .load(std::sync::atomic::Ordering::Relaxed)
                || shared.http_live_epoch == Some(shared.http_replay_epoch))
    }

    pub fn caught_up(&self) -> bool {
        let shared = lock(&self.shared);
        shared.caught_up
            && !shared.needs_checkpoint
            && !shared.gap_repair
            && shared.refresh_completed >= shared.refresh_requested
            && self.queue_read_settled()
    }

    pub fn stats(&self) -> ChatStatsSnapshot {
        use std::sync::atomic::Ordering::Relaxed;
        let shared = lock(&self.shared);
        let server = shared.server.clone().unwrap_or_default();
        ChatStatsSnapshot {
            connected: self.flags.connected.load(Relaxed),
            server_known: shared.server.is_some(),
            cursor: shared.cursor,
            head_seq: server.head_seq,
            seq_floor: server.seq_floor,
            checkpoint_seq: server.checkpoint_seq,
            checkpoint_size: server.checkpoint_size,
            row_count: server.row_count,
            row_bytes: server.row_bytes,
            pending_pushes: shared.pending.len() as u64,
            rejoins: self.flags.rejoins.load(Relaxed),
            disconnects: self.flags.disconnects.load(Relaxed),
            rejected: self.flags.rejected.load(Relaxed),
            server_resets: self.flags.server_resets.load(Relaxed),
        }
    }

    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.as_mut() {
            let _ = task.await;
        }
        self.task.take();
        let offline = lock(&self.offline_task).take();
        if let Some(task) = offline {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for ChatClient {
    fn drop(&mut self) {
        if let Some(task) = lock(&self.offline_task).take() {
            task.abort();
        }
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

struct Actor {
    shared: Arc<Mutex<Shared>>,
    rejection_done: Arc<Condvar>,
    sink: Arc<dyn ChatDocSink>,
    fetcher: Arc<dyn CheckpointFetcher>,
    device_id: String,
    connector: Arc<dyn BinConnector>,
    tuning: ChatTuning,
    events: broadcast::Sender<ChatEvent>,
    shutdown: watch::Receiver<bool>,
    nudge: mpsc::Sender<()>,
    nudge_rx: mpsc::Receiver<()>,
    probe_rx: mpsc::Receiver<()>,
    redial_rx: mpsc::Receiver<()>,
    presence_outbox: Arc<(Mutex<PresenceOutbox>, Notify)>,
    ctrl_rx: mpsc::Receiver<Vec<u8>>,
    flags: Arc<Flags>,
    cursor_amnesty_done: Arc<std::sync::atomic::AtomicBool>,
    transport: Option<Arc<dyn ChatTransport>>,
    offline_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    sync_busy: Arc<std::sync::atomic::AtomicBool>,
    checkpoint_gate: Arc<tokio::sync::Mutex<()>>,
    relay: Option<crate::chat_relay::RelayHandle>,
    resumed: bool,
    env: SyncEnv,
}

enum SessionEnd {
    Reconnect(String),
    Forbidden(String),
    Stop,
}

enum Waited {
    Elapsed,
    Woke,
    Shutdown,
}

impl Actor {
    fn set_connection_state(
        &self,
        state: cielon_proto::SubscriptionState,
        error: Option<String>,
    ) {
        let changed = {
            let mut shared = lock(&self.shared);
            if shared.connection_state == state && shared.last_error == error {
                false
            } else {
                shared.connection_state = state;
                shared.last_error = error.clone();
                true
            }
        };
        if changed {
            let _ = self.events.send(ChatEvent::StateChanged { state, error });
        }
    }

    async fn run(mut self, ready: oneshot::Sender<Result<(), SyncError>>) {
        let mut ready = Some(ready);
        let mut backoff = BACKOFF_BASE;
        if self.transport.is_some() {
            if let Some(ready) = ready.take() {
                let _ = ready.send(Ok(()));
            }
            self.spawn_offline_sync();
        }
        let mut wake = self.env.signals.subscribe_wake();
        let mut online = self.env.signals.subscribe_online();
        loop {
            if *self.shutdown.borrow() {
                return;
            }
            if self.env.signals.is_resting() {
                let mut shutdown_rest = self.shutdown.clone();
                tokio::select! {
                    biased;
                    _ = shutdown_rest.wait_for(|stop| *stop) => return,
                    _ = self.env.signals.until_awake() => {}
                }
                continue;
            }
            let attempt = self
                .flags
                .dial_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1;
            while self.redial_rx.try_recv().is_ok() {}
            tracing::info!(attempt, "chat2 dialing");
            let dial = tokio::select! {
                result = tokio::time::timeout(CONNECT_TIMEOUT, self.connector.connect()) => result,
                _ = self.shutdown.changed() => {
                    tracing::info!(attempt, "chat2 stopped while dialing");
                    return;
                }
            };
            let pipe = match dial {
                Ok(Ok(pipe)) => pipe,
                Ok(Err(err)) => {
                    if matches!(&err, SyncError::Auth(_) | SyncError::JoinRefused(_)) {
                        self.set_connection_state(
                            cielon_proto::SubscriptionState::Failed,
                            Some(err.to_string()),
                        );
                        if let Some(ready) = ready.take() {
                            let _ = ready.send(Err(err));
                            return;
                        }
                        tracing::warn!(error = %err, attempt, "chat2 dial forbidden/unauthorized");
                        match self.wait_backoff(&mut wake, &mut online, BACKOFF_CAP).await {
                            Waited::Shutdown => return,
                            Waited::Woke => backoff = BACKOFF_BASE,
                            Waited::Elapsed => {}
                        }
                        continue;
                    }
                    self.set_connection_state(
                        cielon_proto::SubscriptionState::Disconnected,
                        Some(err.to_string()),
                    );
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(err));
                        return;
                    }
                    if let SyncError::Throttled { retry_after, .. } = &err {
                        let wait = note_throttle(&self.flags.ws_backoff, *retry_after, self.env.now());
                        tracing::warn!(
                            error = %err,
                            wait_ms = wait.as_millis() as u64,
                            attempt,
                            "chat2 dial throttled; backing off"
                        );
                    } else {
                        tracing::warn!(error = %err, attempt, "chat2 dial failed; backing off");
                    }
                    self.flags.failed_dials.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.spawn_offline_sync();
                    match self.wait_backoff(&mut wake, &mut online, backoff).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                    continue;
                }
                Err(_) => {
                    self.set_connection_state(
                        cielon_proto::SubscriptionState::Disconnected,
                        Some("connect timeout".into()),
                    );
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(SyncError::WebSocket("connect timeout".into())));
                        return;
                    }
                    tracing::warn!(attempt, "chat2 dial timed out; backing off");
                    self.flags.failed_dials.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.spawn_offline_sync();
                    match self.wait_backoff(&mut wake, &mut online, backoff).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                    continue;
                }
            };

            tracing::info!(attempt, "chat2 dialed; joining");
            let session_started = self.env.now();
            let mut shutdown = self.shutdown.clone();
            let signals = self.env.signals.clone();
            let end = tokio::select! {
                biased;
                _ = shutdown.wait_for(|stop| *stop) => SessionEnd::Stop,
                _ = signals.until_resting() => SessionEnd::Reconnect("resting".into()),
                end = self.run_session(pipe, &mut ready) => end,
            };
            match end {
                SessionEnd::Stop => {
                    tracing::info!("chat2 stopped");
                    return;
                }
                SessionEnd::Forbidden(reason) => {
                    self.flags
                        .connected
                        .swap(false, std::sync::atomic::Ordering::AcqRel);
                    self.flags.room_answer.store(ROOM_NO_ANSWER, std::sync::atomic::Ordering::Release);
                    self.set_connection_state(
                        cielon_proto::SubscriptionState::Failed,
                        Some(reason.clone()),
                    );
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(SyncError::JoinRefused(reason)));
                        return;
                    }
                    tracing::warn!("chat2 session rejected (forbidden/4403); parking");
                    match self.wait_backoff(&mut wake, &mut online, BACKOFF_CAP).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => {}
                    }
                }
                SessionEnd::Reconnect(reason) => {
                    use std::sync::atomic::Ordering::Relaxed;
                    let joined = self
                        .flags
                        .connected
                        .swap(false, std::sync::atomic::Ordering::AcqRel);
                    self.flags.room_answer.store(ROOM_NO_ANSWER, std::sync::atomic::Ordering::Release);
                    if !joined {
                        self.flags.failed_dials.fetch_add(1, Relaxed);
                    }
                    if joined {
                        let mut shared = lock(&self.shared);
                        shared.http_replay_epoch = shared.http_replay_epoch.wrapping_add(1);
                    }
                    self.flags.disconnects.fetch_add(1, Relaxed);
                    self.set_connection_state(
                        cielon_proto::SubscriptionState::Disconnected,
                        Some(reason),
                    );
                    let _ = self.events.send(ChatEvent::Disconnected);
                    if ready.is_some() {
                        if let Some(ready) = ready.take() {
                            let _ = ready
                                .send(Err(SyncError::Protocol("chat2 handshake failed".into())));
                        }
                        return;
                    }
                    if joined
                        && self.env.now().saturating_duration_since(session_started) >= STABLE_RESET
                    {
                        backoff = BACKOFF_BASE;
                    }
                    tracing::info!(joined, backoff_ms = backoff.as_millis() as u64, "chat2 session ended; reconnecting");
                    self.spawn_offline_sync();
                    match self.wait_backoff(&mut wake, &mut online, backoff).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                }
            }
        }
    }

    async fn wait_after_wake(&mut self) -> Waited {
        let remaining = throttle_remaining(&self.flags.ws_backoff, self.env.now());
        let delay = remaining.max(self.env.jitter(BACKOFF_BASE));
        tokio::select! {
            biased;
            _ = self.shutdown.wait_for(|stop| *stop) => Waited::Shutdown,
            _ = tokio::time::sleep(delay) => Waited::Woke,
        }
    }

    async fn wait_backoff(
        &mut self,
        wake: &mut tokio::sync::broadcast::Receiver<()>,
        online: &mut tokio::sync::broadcast::Receiver<()>,
        wait: Duration,
    ) -> Waited {
        while wake.try_recv().is_ok() {}
        while online.try_recv().is_ok() {}
        let wait = wait.max(throttle_remaining(&self.flags.ws_backoff, self.env.now()));
        let offline = self.env.signals.path_is_offline();
        let wait = if offline {
            wait.max(OFFLINE_PARK_RECHECK)
        } else {
            wait
        };
        tracing::debug!(wait_ms = wait.as_millis() as u64, offline, "chat2 backing off");
        let jitter = self.env.jitter(wait / 4);
        let waited = tokio::select! {
            _ = tokio::time::sleep(wait + jitter) => Waited::Elapsed,
            _ = wake.recv() => Waited::Woke,
            _ = online.recv() => Waited::Woke,
            _ = self.redial_rx.recv() => Waited::Woke,
            _ = self.shutdown.wait_for(|stop| *stop) => Waited::Shutdown,
        };
        let waited = match waited {
            Waited::Woke => self.wait_after_wake().await,
            other => other,
        };
        tracing::debug!(woke = matches!(waited, Waited::Woke), stopped = matches!(waited, Waited::Shutdown), "chat2 backoff over");
        waited
    }

    async fn run_session(
        &mut self,
        mut pipe: BinPipe,
        ready: &mut Option<oneshot::Sender<Result<(), SyncError>>>,
    ) -> SessionEnd {
        use std::sync::atomic::Ordering::Relaxed;

        {
            let mut shared = lock(&self.shared);
            shared.replaying_gap = false;
            shared.rows_req_outstanding = false;
        }
        let cursor = lock(&self.shared).cursor;
        let (gen_hint, relaying_hint) = self.relay.as_ref().map_or((None, None), |relay| relay.hello());
        let hello = wire::encode(
            frame_type::HELLO,
            &wire::HelloHeader {
                cursor,
                device: &self.device_id,
                relay: self.relay.is_some().then_some(1),
                room_gen: gen_hint,
                relaying: relaying_hint,
            },
            &[],
        );
        if pipe.tx.send(hello).await.is_err() {
            return pipe.take_session_end();
        }
        let state = tokio::time::timeout(HELLO_DEADLINE, async {
            loop {
                let bytes = pipe.rx.recv().await?;
                let Some(frame) = wire::decode(&bytes) else {
                    tracing::warn!("chat2: bad frame during handshake");
                    return None;
                };
                if frame.kind == frame_type::STATE {
                    return Some(frame);
                }
            }
        })
        .await;
        let state_frame = match state {
            Ok(Some(frame)) => frame,
            Ok(None) => return pipe.take_session_end(),
            Err(_) => {
                tracing::warn!("chat2: no state frame within deadline");
                return SessionEnd::Reconnect("state handshake timeout".into());
            }
        };
        let Ok(state) = serde_json::from_value::<wire::StateHeader>(state_frame.header.clone())
        else {
            tracing::warn!("chat2: malformed state header");
            return SessionEnd::Reconnect("malformed state header".into());
        };
        self.flags.server_frozen.store(
            state_is_locked(&state),
            std::sync::atomic::Ordering::Release,
        );
        self.flags.server_read_only.store(
            state_is_read_only(&state),
            std::sync::atomic::Ordering::Release,
        );
        {
            let mut shared = lock(&self.shared);
            shared.server = Some(state.clone());
            shared.replaying_gap = false;
            shared.rows_req_outstanding = false;
            shared.presence.clear();
            shared.presence_hw.clear();
        }
        self.flags.failed_dials.store(0, Relaxed);
        self.flags.socketless.store(false, Relaxed);
        clear_throttle(&self.flags.ws_backoff);
        {
            let mut shared = lock(&self.shared);
            if shared.room_frontier != state_frame.payload {
                shared.room_frontier = state_frame.payload.to_vec();
                shared.parked_checkpoint_tried = false;
            }
        }
        if !state_frame.payload.is_empty() {
            self.sink.observe_checkpoint_frontier(&state_frame.payload);
        }
        self.flags.room_relay_dirty.store(
            state_frame.header["relayDirty"].as_u64() == Some(1),
            std::sync::atomic::Ordering::Release,
        );
        let mut relay_out: Option<mpsc::Receiver<Vec<u8>>> = None;
        let mut relay_events = None;
        if let Some(relay) = &self.relay {
            let offered = state_frame.header["relay"].as_u64() == Some(1);
            self.flags.room_answer.store(
                if offered { ROOM_HAS_LAYER } else { ROOM_NO_LAYER },
                std::sync::atomic::Ordering::Release,
            );
            {
                let mut shared = lock(&self.shared);
                shared.relay_session = offered;
                if !offered {
                    shared.relay_parked = false;
                }
            }
            if offered {
                if state_frame.header["legacyPeers"].as_u64().unwrap_or(0) > 0 {
                    relay.legacy_peer();
                }
                let (tx, rx) = mpsc::channel(crate::chat_relay::PATH_QUEUE);
                relay.room_up(tx);
                relay_out = Some(rx);
                relay_events = Some(relay.events());
            }
        }
        if lock(&self.shared).cursor > state.head_seq {
            self.sink.reset_cursor(0);
            self.flags.server_resets.fetch_add(1, Relaxed);
            tracing::warn!(
                cursor = lock(&self.shared).cursor,
                head_seq = state.head_seq,
                "chat2: server lost state (headSeq < cursor) — treating as \
                 fresh; host should re-seed via checkpoint"
            );
            let _ = self.events.send(ChatEvent::ServerReset);
        }
        apply_cursor_amnesty(
            &self.shared,
            self.sink.as_ref(),
            &state,
            &self.cursor_amnesty_done,
        );
        let cursor = lock(&self.shared).cursor;
        tracing::info!(
            relay = self.relay.is_some() && lock(&self.shared).relay_session,
            head_seq = state.head_seq,
            "chat2 joined"
        );
        self.flags
            .connected
            .store(true, std::sync::atomic::Ordering::Release);
        if ready.is_none() {
            self.flags.rejoins.fetch_add(1, Relaxed);
        }
        self.set_connection_state(cielon_proto::SubscriptionState::Ready, None);
        let _ = self.events.send(ChatEvent::Connected);

        let (repair_causal_history, repair_generation) = {
            let shared = lock(&self.shared);
            (shared.needs_checkpoint, shared.causal_gap_generation)
        };
        let contained = state.checkpoint_size == 0
            || (!repair_causal_history && self.sink.contains_frontier(&state_frame.payload));
        let deferred = !contained && !repair_causal_history && self.sink.relay_defer_checkpoint();
        {
            let mut shared = lock(&self.shared);
            shared.checkpoint_deferred = deferred;
            if self.relay.is_some() && contained && state.checkpoint_size > 0 {
                shared.parked_checkpoint_tried = true;
            }
        }
        let plan = plan_catch_up(cursor, &state, contained || deferred);
        let after = match plan {
            CatchUpPlan::RowsOnly { after } => after,
            CatchUpPlan::CheckpointThenRows { after } => after,
        };
        lock(&self.shared).cursor = after;
        let refresh_ticket = lock(&self.shared).refresh_requested;
        let rows_req = wire::encode(
            frame_type::ROWS_REQ,
            &wire::RowsReqHeader {
                after,
                exclude_own: self.resumed && !repair_causal_history,
            },
            &[],
        );
        if pipe.tx.send(rows_req).await.is_err() {
            return pipe.take_session_end();
        }
        let raw_presence: Vec<_> = {
            let mut outbox = lock(&self.presence_outbox.0);
            outbox.structured.clear();
            outbox.raw.drain(..).collect()
        };
        for (header, payload) in raw_presence {
            let frame = wire::encode(frame_type::PRESENCE, &header, &payload);
            if pipe.tx.send(frame).await.is_err() {
                return pipe.take_session_end();
            }
        }
        let desired_presence = {
            let mut shared = lock(&self.shared);
            if let Some(desired) = shared.desired_presence.as_mut()
                && desired.state == cielon_proto::PresenceState::Typing
            {
                desired.state = cielon_proto::PresenceState::Viewing;
            }
            shared.desired_presence.clone()
        };
        if let Some(desired) = desired_presence {
            let at = self.env.wall_ms();
            // Reconnect re-announces non-transient state + viewport + explicit openDoor, NEVER stale pointers or typing drafts.
            let announce_state = if desired.state == cielon_proto::PresenceState::Typing {
                cielon_proto::PresenceState::Viewing
            } else {
                desired.state
            };
            let payload = encode_presence_payload(
                desired.viewport.as_ref().map(Some),
                None,
                Some(desired.open_door.unwrap_or(false)),
                None,
            );
            let frame = wire::encode(
                frame_type::PRESENCE,
                &wire::PresenceOutHeader {
                    at,
                    state: Some(announce_state.as_str().to_string()),
                },
                &payload,
            );
            if pipe.tx.send(frame).await.is_err() {
                return pipe.take_session_end();
            }
        }
        let mut in_flight = HashSet::new();
        if !self.push_pending(&mut pipe, &mut in_flight).await {
            return pipe.take_session_end();
        }
        let mut buffered: Vec<wire::WireFrame> = Vec::new();
        let mut buffered_bytes: usize = 0;
        let mut buffered_overflowed = false;
        if let CatchUpPlan::CheckpointThenRows { .. } = plan {
            tracing::info!(
                checkpoint_seq = state.checkpoint_seq,
                checkpoint_size = state.checkpoint_size,
                "chat2: fetching checkpoint (rows streaming in parallel)"
            );
            let fetch = fetch_once(
                self.checkpoint_gate.clone(),
                self.fetcher.clone(),
                self.sink.clone(),
                state_frame.payload.to_vec(),
                repair_causal_history,
            );
            tokio::pin!(fetch);
            let deadline = tokio::time::sleep(CHECKPOINT_FETCH_DEADLINE);
            tokio::pin!(deadline);
            let (gate, bytes) = loop {
                tokio::select! {
                    fetched = &mut fetch => match fetched {
                        Ok(fetched) => break fetched,
                        Err(err) => {
                            tracing::warn!(error = %err, "chat2: checkpoint fetch failed");
                            return SessionEnd::Reconnect(err.to_string());
                        }
                    },
                    _ = &mut deadline => {
                        tracing::warn!("chat2: checkpoint fetch timed out; redialing");
                        return SessionEnd::Reconnect("checkpoint fetch timeout".into());
                    }
                    _ = self.shutdown.changed() => return SessionEnd::Stop,
                    out = recv_relay(&mut relay_out) => match out {
                        Some(frame) => {
                            log_relay_out(&frame, "checkpoint");
                            if pipe.tx.send(frame).await.is_err() {
                                return pipe.take_session_end();
                            }
                        }
                        None => relay_out = None,
                    },
                    inbound = pipe.rx.recv() => match inbound {
                        Some(raw) => match wire::decode(&raw) {
                            Some(frame) => {
                                if !buffered_overflowed {
                                    let frame_bytes = frame.payload.len();
                                    if buffered.len() >= MAX_CHECKPOINT_BUFFERED_FRAMES
                                        || buffered_bytes.saturating_add(frame_bytes)
                                            > MAX_CHECKPOINT_BUFFERED_BYTES
                                    {
                                        tracing::warn!(
                                            frames = buffered.len(),
                                            bytes = buffered_bytes,
                                            "chat2: live frames during checkpoint fetch exceeded buffer cap; will resync after checkpoint apply"
                                        );
                                        buffered.clear();
                                        buffered_bytes = 0;
                                        buffered_overflowed = true;
                                    } else {
                                        buffered_bytes = buffered_bytes.saturating_add(frame_bytes);
                                        buffered.push(frame);
                                    }
                                }
                            }
                            None => {
                                tracing::warn!("chat2: unparseable frame during checkpoint fetch");
                                return SessionEnd::Reconnect("unparseable frame".into());
                            }
                        },
                        None => return pipe.take_session_end(),
                    }
                }
            };
            if let Some(bytes) = bytes
                && let Err(err) = self.sink.apply_checkpoint(&bytes, state.checkpoint_seq)
            {
                tracing::warn!(error = %err, "chat2: checkpoint import failed");
                return SessionEnd::Reconnect(err);
            }
            drop(gate);
            let mut shared = lock(&self.shared);
            shared.cursor = shared.cursor.max(state.checkpoint_seq);
            if self.relay.is_some() {
                shared.parked_checkpoint_tried = true;
            }
            drop(shared);
            let _ = self.events.send(ChatEvent::Applied);
            if buffered_overflowed {
                return SessionEnd::Reconnect(
                    "checkpoint live buffer cap exceeded; resyncing".into(),
                );
            }
        }
        {
            let mut shared = lock(&self.shared);
            if shared.causal_gap_generation == repair_generation {
                shared.needs_checkpoint = false;
            }
        }
        let mut head_seq: Option<u64> = None;
        for frame in buffered.drain(..) {
            if head_seq.is_none() && frame.kind == frame_type::ROWS_DONE {
                let Ok(done) = serde_json::from_value::<wire::RowsDoneHeader>(frame.header) else {
                    return SessionEnd::Reconnect("malformed rows_done".into());
                };
                head_seq = Some(done.head_seq);
                continue;
            }
            if !self.handle_frame_with_replay(frame, head_seq.is_none()) {
                return SessionEnd::Reconnect("bad frame".into());
            }
        }
        let head_seq = match head_seq {
            Some(seq) => seq,
            None => {
                let backfill = tokio::time::timeout(BACKFILL_DEADLINE, async {
                    loop {
                        let bytes = tokio::select! {
                            inbound = pipe.rx.recv() => inbound?,
                            out = recv_relay(&mut relay_out) => {
                                match out {
                                    Some(frame) => {
                                        log_relay_out(&frame, "backfill");
                                        pipe.tx.send(frame).await.ok()?
                                    }
                                    None => relay_out = None,
                                }
                                continue;
                            }
                        };
                        let Some(frame) = wire::decode(&bytes) else {
                            return None;
                        };
                        match frame.kind {
                            frame_type::ROWS_DONE => {
                                let done: wire::RowsDoneHeader =
                                    serde_json::from_value(frame.header).ok()?;
                                return Some(done.head_seq);
                            }
                            _ => {
                                if !self.handle_frame_with_replay(frame, true) {
                                    return None;
                                }
                            }
                        }
                    }
                })
                .await;
                match backfill {
                    Ok(Some(seq)) => seq,
                    Ok(None) => {
                        tracing::warn!("chat2: backfill interrupted");
                        return pipe.take_session_end();
                    }
                    Err(_) => {
                        tracing::warn!("chat2: backfill did not complete");
                        return SessionEnd::Reconnect("backfill timeout".into());
                    }
                }
            }
        };
        self.resumed = true;
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
        if !lock(&self.shared).needs_checkpoint {
            let mut shared = lock(&self.shared);
            shared.caught_up = true;
            if !shared.gap_repair && (shared.cursor >= head_seq || shared.relay_parked) {
                shared.refresh_completed = shared.refresh_completed.max(refresh_ticket);
            }
            drop(shared);
            let _ = self.events.send(ChatEvent::CaughtUp { head_seq });
        }

        let mut last_frame = tokio::time::Instant::now();
        let mut last_transcript_check = last_frame;
        let mut probe_deadline: Option<tokio::time::Instant> = None;
        let mut gap_repairs = 0u32;
        let mut refresh_in_flight: Option<(u64, tokio::time::Instant)> = None;
        let mut refresh_gap_deadline = None;
        const PRESENCE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
        let mut park_wait = lock(&self.shared).park_wait.unwrap_or(RELAY_PARK_RECHECK);
        let mut park_recheck = tokio::time::Instant::now();
        let mut presence_refresh = tokio::time::interval_at(
            tokio::time::Instant::now() + PRESENCE_REFRESH_INTERVAL,
            PRESENCE_REFRESH_INTERVAL,
        );
        presence_refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        if !self.maybe_repair_gap(&mut pipe, &mut gap_repairs).await {
            return pipe.take_session_end();
        }
        loop {
            let (refresh, waiting_on_gap) = {
                let shared = lock(&self.shared);
                let pending = refresh_in_flight.is_none()
                    && shared.refresh_requested > shared.refresh_completed;
                (
                    (pending && !shared.rows_req_outstanding)
                        .then_some((shared.refresh_requested, shared.cursor)),
                    pending && shared.rows_req_outstanding,
                )
            };
            if waiting_on_gap {
                refresh_gap_deadline
                    .get_or_insert_with(|| tokio::time::Instant::now() + BACKFILL_DEADLINE);
            } else {
                refresh_gap_deadline = None;
            }
            if let Some((ticket, after)) = refresh {
                lock(&self.shared).rows_req_outstanding = true;
                let request = wire::encode(
                    frame_type::ROWS_REQ,
                    &wire::RowsReqHeader {
                        after,
                        exclude_own: false,
                    },
                    &[],
                );
                if pipe.tx.send(request).await.is_err() {
                    return pipe.take_session_end();
                }
                refresh_in_flight = Some((ticket, tokio::time::Instant::now() + BACKFILL_DEADLINE));
            }
            let refresh_deadline = refresh_in_flight
                .map(|(_, at)| at)
                .or(refresh_gap_deadline)
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
            // Viewers depend on stored rows. Presence and comments can keep
            // the socket busy indefinitely without proving the transcript is current.
            let mut quiet_probe_at = last_frame + self.tuning.probe_quiet;
            if flags_read_only(&self.flags) && probe_deadline.is_none() {
                quiet_probe_at = quiet_probe_at.min(last_transcript_check + VIEWER_HEAD_CHECK);
            }
            let deadline_at = probe_deadline
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
            let retry_at = lock(&self.shared)
                .retry_at
                .unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(86_400));
            tokio::select! {
                frame = pipe.rx.recv() => {
                    let Some(bytes) = frame else {
                        return pipe.take_session_end();
                    };
                    last_frame = tokio::time::Instant::now();
                    probe_deadline = None;
                    let Some(frame) = wire::decode(&bytes) else {
                        tracing::warn!("chat2: unparseable frame");
                        return SessionEnd::Reconnect("unparseable frame".into());
                    };
                    if matches!(frame.kind, frame_type::ROW | frame_type::PROBE_OK) {
                        last_transcript_check = last_frame;
                    }
                    let refreshed_head = if frame.kind == frame_type::ROWS_DONE {
                        serde_json::from_value::<wire::RowsDoneHeader>(frame.header.clone()).ok()
                    } else {
                        None
                    };
                    if !self.handle_frame(frame) {
                        return SessionEnd::Reconnect("frame rejected".into());
                    }
                    if let Some(done) = refreshed_head
                        && let Some((ticket, _)) = refresh_in_flight.take()
                    {
                        let mut shared = lock(&self.shared);
                        if (shared.cursor >= done.head_seq || shared.relay_parked)
                            && !shared.needs_checkpoint
                            && !shared.gap_repair
                        {
                            shared.refresh_completed = shared.refresh_completed.max(ticket);
                        } else if shared.cursor < done.head_seq {
                            shared.gap_repair = true;
                            shared.row_gap_generation = shared.row_gap_generation.wrapping_add(1);
                        }
                    }
                    if !self.maybe_repair_gap(&mut pipe, &mut gap_repairs).await {
                        return pipe.take_session_end();
                    }
                }
                _ = self.nudge_rx.recv() => {
                    if !self.push_pending(&mut pipe, &mut in_flight).await {
                        return pipe.take_session_end();
                    }
                }
                frame = recv_relay(&mut relay_out) => {
                    if let Some(frame) = frame
                        && log_relay_out(&frame, "live")
                        && pipe.tx.send(frame).await.is_err()
                    {
                        return pipe.take_session_end();
                    }
                }
                event = recv_relay_event(&mut relay_events) => {
                    let applied = matches!(event, Ok(crate::chat_relay::RelayEvent::Applied));
                    if applied && lock(&self.shared).relay_parked {
                        park_recheck = park_recheck.min(tokio::time::Instant::now() + RELAY_PARK_RECHECK);
                        park_wait = RELAY_PARK_RECHECK;
                    }
                }
                _ = tokio::time::sleep_until(park_recheck), if lock(&self.shared).relay_parked => {
                    if park_wait >= PARKED_REHELLO {
                        lock(&self.shared).park_wait = Some((park_wait * 2).min(RELAY_PARK_RECHECK_MAX));
                        return SessionEnd::Reconnect("relay parked rehello".into());
                    }
                    if let Some(relay) = &self.relay {
                        relay.ask_peers();
                    }
                    let after = {
                        let mut shared = lock(&self.shared);
                        shared.relay_parked = false;
                        shared.replaying_gap = true;
                        shared.rows_req_outstanding = true;
                        shared.cursor
                    };
                    let request = wire::encode(
                        frame_type::ROWS_REQ,
                        &wire::RowsReqHeader { after, exclude_own: false },
                        &[],
                    );
                    if pipe.tx.send(request).await.is_err() {
                        return pipe.take_session_end();
                    }
                    park_recheck = tokio::time::Instant::now() + park_wait;
                    park_wait = (park_wait * 2).min(RELAY_PARK_RECHECK_MAX);
                    lock(&self.shared).park_wait = Some(park_wait);
                }
                frames = next_presence_batch(&self.presence_outbox) => {
                    for (header, payload) in frames {
                        if header.state.as_deref().is_some_and(|s| s != "left") {
                            presence_refresh.reset();
                        }
                        let frame = wire::encode(
                            frame_type::PRESENCE,
                            &header,
                            &payload,
                        );
                        if pipe.tx.send(frame).await.is_err() {
                            return pipe.take_session_end();
                        }
                    }
                }
                _ = presence_refresh.tick(), if lock(&self.shared).desired_presence.as_ref().is_some_and(|d| d.state != cielon_proto::PresenceState::Left) => {
                    let desired = {
                        let mut shared = lock(&self.shared);
                        if let Some(desired) = shared.desired_presence.as_mut()
                            && desired.state == cielon_proto::PresenceState::Typing
                        {
                            desired.state = cielon_proto::PresenceState::Viewing;
                        }
                        shared
                            .desired_presence
                            .clone()
                            .filter(|d| d.state != cielon_proto::PresenceState::Left)
                    };
                    if let Some(desired) = desired {
                        let at = self.env.wall_ms();
                        // Heartbeat refreshes non-transient state + viewport + explicit openDoor, NEVER re-emitting transient pointers or drafts.
                        let announce_state = if desired.state == cielon_proto::PresenceState::Typing {
                            cielon_proto::PresenceState::Viewing
                        } else {
                            desired.state
                        };
                        let payload = encode_presence_payload(
                            desired.viewport.as_ref().map(Some),
                            None,
                            Some(desired.open_door.unwrap_or(false)),
                            None,
                        );
                        let frame = wire::encode(
                            frame_type::PRESENCE,
                            &wire::PresenceOutHeader {
                                at,
                                state: Some(announce_state.as_str().to_string()),
                            },
                            &payload,
                        );
                        if pipe.tx.send(frame).await.is_err() {
                            return pipe.take_session_end();
                        }
                    }
                }
                ctrl = self.ctrl_rx.recv() => {
                    if let Some(frame) = ctrl
                        && pipe.tx.send(frame).await.is_err()
                    {
                        return pipe.take_session_end();
                    }
                }
                _ = self.probe_rx.recv() => {
                    if !self.send_probe(&mut pipe, &mut probe_deadline).await {
                        return pipe.take_session_end();
                    }
                }
                _ = tokio::time::sleep_until(refresh_deadline), if refresh_in_flight.is_some() || refresh_gap_deadline.is_some() => {
                    tracing::warn!("chat2: wake catch-up timed out; redialing");
                    return SessionEnd::Reconnect("wake catch-up timeout".into());
                }
                _ = self.redial_rx.recv() => {
                    tracing::info!("chat2: redial requested");
                    return SessionEnd::Reconnect("redial requested".into());
                }
                _ = tokio::time::sleep_until(retry_at) => {
                    lock(&self.shared).retry_at = None;
                    if !self.push_head(&mut pipe, &mut in_flight).await {
                        return pipe.take_session_end();
                    }
                }
                _ = tokio::time::sleep_until(quiet_probe_at) => {
                    if !self.send_probe(&mut pipe, &mut probe_deadline).await {
                        return pipe.take_session_end();
                    }
                    last_frame = tokio::time::Instant::now();
                    last_transcript_check = last_frame;
                }
                _ = tokio::time::sleep_until(deadline_at) => {
                    tracing::warn!("chat2: probe unanswered past deadline; redialing");
                    return SessionEnd::Reconnect("probe timeout".into());
                }
                _ = self.shutdown.changed() => {
                    if *self.shutdown.borrow() {
                        return SessionEnd::Stop;
                    }
                }
            }
        }
    }

    async fn send_probe(
        &self,
        pipe: &mut BinPipe,
        probe_deadline: &mut Option<tokio::time::Instant>,
    ) -> bool {
        let frame = wire::encode(frame_type::PROBE, &serde_json::json!({}), &[]);
        if pipe.tx.send(frame).await.is_err() {
            return false;
        }
        if probe_deadline.is_none() {
            *probe_deadline = Some(tokio::time::Instant::now() + PROBE_DEADLINE);
        }
        true
    }

    async fn push_head(&self, pipe: &mut BinPipe, in_flight: &mut HashSet<String>) -> bool {
        if flags_read_only(&self.flags) {
            return true;
        }
        let push = {
            let shared = lock(&self.shared);
            if shared.rejecting > 0 || shared.closed {
                return true;
            }
            shared.pending.front().cloned()
        };
        let Some(push) = push else { return true };
        match ensure_durable(&self.shared, self.sink.as_ref(), &push) {
            DurablePush::Ready => {}
            DurablePush::Skip => return true,
            DurablePush::Failed => return false,
        }
        let frame = wire::encode(
            self.push_kind(),
            &wire::PushHeader {
                batch_id: &push.batch_id,
            },
            &push.bytes,
        );
        if pipe.tx.send(frame).await.is_err() {
            return false;
        }
        in_flight.insert(push.batch_id);
        true
    }

    fn push_kind(&self) -> u8 {
        use std::sync::atomic::Ordering::Relaxed;
        let queue = self.relay.as_ref().is_some_and(|relay| relay.queue_pushes());
        if queue && self.flags.room_answer.load(Relaxed) == ROOM_HAS_LAYER {
            frame_type::ENQUEUE
        } else {
            frame_type::PUSH
        }
    }

    fn spawn_offline_sync(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.env.signals.is_resting() {
            return;
        }
        let Some(transport) = self.transport.clone() else {
            return;
        };
        let now = self.env.now();
        let Some(busy_guard) = try_claim_offline_sync(&self.sync_busy, &self.flags, now) else {
            return;
        };
        let shared = self.shared.clone();
        let rejection_done = self.rejection_done.clone();
        let sink = self.sink.clone();
        let fetcher = self.fetcher.clone();
        let checkpoint_gate = self.checkpoint_gate.clone();
        let relay_client = self.relay.is_some();
        let events = self.events.clone();
        let env = self.env.clone();
        let amnesty = self.cursor_amnesty_done.clone();
        let failed_dials = self.flags.failed_dials.load(Relaxed);
        let failing_for = {
            let mut since = lock(&self.flags.failing_since);
            if failed_dials == 0 {
                *since = None;
            } else {
                since.get_or_insert(now);
            }
            since.map_or(Duration::ZERO, |at| now.saturating_duration_since(at))
        };
        let dials_failing = self.relay.is_some()
            && failed_dials >= FALLBACK_AFTER_FAILED_DIALS
            && failing_for >= FALLBACK_AFTER_FAILING_FOR;
        let socketless = self.flags.socketless.load(Relaxed);
        let hold_for_queue = !socketless
            && failing_for < QUEUE_HOLD_WHILE_DIALING
            && self.relay.as_ref().is_some_and(|relay| relay.queue_pushes());
        let flags = self.flags.clone();
        let task = tokio::spawn(async move {
            let _busy_guard = busy_guard;
            if flags.connected.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            let read_only = flags_read_only(&flags);
            let batches: Vec<PendingPush> = if hold_for_queue || read_only {
                Vec::new()
            } else {
                let sh = lock(&shared);
                if sh.rejecting > 0 || sh.closed {
                    Vec::new()
                } else {
                    sh.pending.iter().cloned().collect()
                }
            };
            for push in batches {
                match ensure_durable(&shared, sink.as_ref(), &push) {
                    DurablePush::Ready => {}
                    DurablePush::Skip | DurablePush::Failed => break,
                }
                let batch_id = push.batch_id.clone();
                match transport.push(push.batch_id, push.bytes).await {
                    Ok(ack) => {
                        clear_throttle(&flags.http_backoff);
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&ack) {
                            if let (Some(b), Some(seq)) = (v["batchId"].as_str(), v["seq"].as_u64())
                            {
                                let mut sh = lock(&shared);
                                let still_pending = sh.rejecting == 0
                                    && sh.pending.iter().any(|p| p.batch_id == b);
                                if still_pending {
                                    if sink.acknowledge_update(b).is_ok() {
                                        sh.pending.retain(|p| p.batch_id != b);
                                    }
                                    if seq <= sh.cursor + 1 {
                                        sh.cursor = sh.cursor.max(seq);
                                    }
                                    let cursor = sh.cursor;
                                    drop(sh);
                                    sink.advance_cursor(cursor);
                                    let _ = events.send(ChatEvent::Applied);
                                }
                            }
                        }
                    }
                    Err(SyncError::Throttled {
                        message,
                        retry_after,
                    }) => {
                        let wait = note_throttle(&flags.http_backoff, retry_after, env.now());
                        tracing::warn!(
                            error = %message,
                            wait_ms = wait.as_millis() as u64,
                            "chat2: http push throttled; backing off"
                        );
                        return;
                    }
                    Err(err) => {
                        if let Some(code) = permanent_http_rejection_code(&err) {
                            clear_throttle(&flags.http_backoff);
                            reject_permanent_batch(
                                &shared,
                                &rejection_done,
                                sink.as_ref(),
                                &flags,
                                &events,
                                &env,
                                code,
                                &batch_id,
                                true,
                            );
                            break;
                        }
                        tracing::warn!(error = %err, "chat2: http push failed; will retry");
                        break;
                    }
                }
            }
            if flags.connected.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            let (cursor, replay_epoch, mut was_live, refresh_ticket, gap_generation) = {
                let mut sh = lock(&shared);
                let was_live = sh.http_live_epoch.take() == Some(sh.http_replay_epoch);
                (
                    sh.cursor,
                    sh.http_replay_epoch,
                    was_live,
                    sh.refresh_requested,
                    sh.row_gap_generation,
                )
            };
            let pull = if socketless {
                transport.fetch_rows_fallback(cursor)
            } else {
                transport.fetch_rows(cursor)
            };
            let body = match pull.await {
                Ok(body) => {
                    clear_throttle(&flags.http_backoff);
                    if dials_failing && !flags.connected.load(std::sync::atomic::Ordering::Acquire) {
                        flags.socketless.store(true, Relaxed);
                    }
                    body
                }
                Err(SyncError::Throttled {
                    message,
                    retry_after,
                }) => {
                    let wait = note_throttle(&flags.http_backoff, retry_after, env.now());
                    tracing::warn!(
                        error = %message,
                        wait_ms = wait.as_millis() as u64,
                        "chat2: http pull throttled; backing off"
                    );
                    let mut sh = lock(&shared);
                    sh.http_replay_epoch = sh.http_replay_epoch.wrapping_add(1);
                    return;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "chat2: http pull failed; will retry");
                    let mut sh = lock(&shared);
                    sh.http_replay_epoch = sh.http_replay_epoch.wrapping_add(1);
                    return;
                }
            };
            let frames = match decode_http_rows_body(&body) {
                Ok(frames) => frames,
                Err(err) => {
                    tracing::warn!(error = %err, "chat2: http pull body truncated or malformed; will retry");
                    let mut sh = lock(&shared);
                    sh.http_replay_epoch = sh.http_replay_epoch.wrapping_add(1);
                    return;
                }
            };
            let mut iter = frames.into_iter();
            let Some(state_frame) = iter.next() else {
                return;
            };
            if state_frame.kind == frame_type::STATE {
                if let Ok(state) =
                    serde_json::from_value::<wire::StateHeader>(state_frame.header.clone())
                {
                    {
                        let mut sh = lock(&shared);
                        if flags.connected.load(std::sync::atomic::Ordering::Acquire)
                            || (sh.cursor > state.head_seq && cursor <= state.head_seq)
                        {
                            return;
                        }
                        flags.server_frozen.store(
                            state_is_locked(&state),
                            std::sync::atomic::Ordering::Release,
                        );
                        flags.server_read_only.store(
                            state_is_read_only(&state),
                            std::sync::atomic::Ordering::Release,
                        );
                        sh.server = Some(state.clone());
                        if !state_frame.payload.is_empty()
                            && sh.room_frontier != state_frame.payload
                        {
                            sh.room_frontier = state_frame.payload.to_vec();
                            sh.parked_checkpoint_tried = false;
                        }
                    }
                    if !state_frame.payload.is_empty() {
                        sink.observe_checkpoint_frontier(&state_frame.payload);
                    }
                    apply_cursor_amnesty(&shared, sink.as_ref(), &state, &amnesty);
                    let repaired_cursor = lock(&shared).cursor;
                    if repaired_cursor < cursor && cursor <= state.head_seq {
                        return;
                    }
                    let (repair_causal_history, repair_generation) = {
                        let shared = lock(&shared);
                        (shared.needs_checkpoint, shared.causal_gap_generation)
                    };
                    let contained = state.checkpoint_size == 0
                        || (!repair_causal_history && sink.contains_frontier(&state_frame.payload));
                    let deferred = !contained && !repair_causal_history && sink.relay_defer_checkpoint();
                    {
                        let mut sh = lock(&shared);
                        if flags.connected.load(std::sync::atomic::Ordering::Acquire)
                            || (sh.cursor > state.head_seq && cursor <= state.head_seq)
                        {
                            return;
                        }
                        sh.checkpoint_deferred = deferred;
                        if deferred {
                            sh.room_frontier = state_frame.payload.to_vec();
                        }
                        if relay_client && contained && state.checkpoint_size > 0 {
                            sh.parked_checkpoint_tried = true;
                        }
                    }
                    let plan = plan_catch_up(cursor, &state, contained || deferred);
                    if repair_causal_history || cursor > state.head_seq {
                        was_live = false;
                    }
                    if cursor > state.head_seq {
                        if flags.connected.load(std::sync::atomic::Ordering::Acquire) {
                            return;
                        }
                        sink.reset_cursor(0);
                    }
                    if let CatchUpPlan::CheckpointThenRows { .. } = plan {
                        was_live = false;
                        let fetched = tokio::time::timeout(
                            CHECKPOINT_FETCH_DEADLINE,
                            fetch_once(
                                checkpoint_gate,
                                fetcher.clone(),
                                sink.clone(),
                                state_frame.payload.to_vec(),
                                repair_causal_history,
                            ),
                        )
                        .await;
                        match fetched {
                            Ok(Ok((_gate, bytes))) => {
                                if lock(&shared).cursor > state.head_seq
                                    && cursor <= state.head_seq
                                {
                                    return;
                                }
                                if let Some(bytes) = bytes
                                    && sink.apply_checkpoint(&bytes, state.checkpoint_seq).is_err()
                                {
                                    return;
                                }
                                if flags.connected.load(std::sync::atomic::Ordering::Acquire) {
                                    return;
                                }
                                if relay_client {
                                    let mut sh = lock(&shared);
                                    sh.room_frontier = state_frame.payload.to_vec();
                                    sh.parked_checkpoint_tried = true;
                                }
                                let _ = events.send(ChatEvent::Applied);
                            }
                            _ => {
                                return;
                            }
                        }
                    }
                    let after = match plan {
                        CatchUpPlan::RowsOnly { after }
                        | CatchUpPlan::CheckpointThenRows { after } => after,
                    };
                    let mut sh = lock(&shared);
                    if flags.connected.load(std::sync::atomic::Ordering::Acquire)
                        || (sh.cursor > state.head_seq && cursor <= state.head_seq)
                    {
                        return;
                    }
                    sh.cursor = if cursor > state.head_seq {
                        after
                    } else {
                        sh.cursor.max(after)
                    };
                    if sh.causal_gap_generation == repair_generation {
                        sh.needs_checkpoint = false;
                    }
                }
            }
            let mut applied = false;
            for frame in iter {
                if flags.connected.load(std::sync::atomic::Ordering::Acquire) {
                    break;
                }
                match frame.kind {
                    frame_type::ROW => {
                        let Ok(row) = serde_json::from_value::<wire::RowHeader>(frame.header)
                        else {
                            continue;
                        };
                        let replay = {
                            let sh = lock(&shared);
                            !was_live || sh.http_replay_epoch != replay_epoch || sh.needs_checkpoint
                        };
                        apply_remote_row(&shared, sink.as_ref(), &frame.payload, row.seq, replay);
                        applied = true;
                    }
                    frame_type::ROWS_DONE => {
                        if let Ok(done) =
                            serde_json::from_value::<wire::RowsDoneHeader>(frame.header)
                        {
                            let mut caught_up_head = None;
                            let mut sh = lock(&shared);
                            if sh.http_replay_epoch == replay_epoch
                                && (sh.cursor >= done.head_seq || sh.relay_parked)
                                && !sh.needs_checkpoint
                            {
                                sh.http_live_epoch = Some(replay_epoch);
                                sh.caught_up = true;
                                if sh.row_gap_generation == gap_generation {
                                    sh.gap_repair = false;
                                }
                                if !sh.gap_repair {
                                    sh.refresh_completed = sh.refresh_completed.max(refresh_ticket);
                                    caught_up_head = Some(done.head_seq);
                                }
                            }
                            drop(sh);
                            if let Some(head_seq) = caught_up_head {
                                let _ = events.send(ChatEvent::CaughtUp { head_seq });
                            }
                        }
                    }
                    _ => {}
                }
            }
            if applied {
                let _ = events.send(ChatEvent::Applied);
            }
        });
        *lock(&self.offline_task) = Some(task);
    }

    async fn maybe_repair_gap(&self, pipe: &mut BinPipe, repairs: &mut u32) -> bool {
        const MAX_GAP_REPAIRS_PER_SESSION: u32 = 3;
        let (repair, after) = {
            let mut shared = lock(&self.shared);
            if shared.needs_checkpoint {
                return false;
            }
            if shared.rows_req_outstanding {
                return true;
            }
            (std::mem::take(&mut shared.gap_repair), shared.cursor)
        };
        if !repair {
            return true;
        }
        {
            let mut shared = lock(&self.shared);
            shared.replaying_gap = true;
            shared.rows_req_outstanding = true;
        }
        *repairs += 1;
        if *repairs > MAX_GAP_REPAIRS_PER_SESSION {
            tracing::warn!("chat2: gap repairs exhausted; redialing for a full catch-up");
            return false;
        }
        tracing::info!(
            after,
            attempt = *repairs,
            "chat2: backfilling over a row gap"
        );
        let req = wire::encode(
            frame_type::ROWS_REQ,
            &wire::RowsReqHeader {
                after,
                exclude_own: false,
            },
            &[],
        );
        pipe.tx.send(req).await.is_ok()
    }

    async fn push_pending(&self, pipe: &mut BinPipe, in_flight: &mut HashSet<String>) -> bool {
        if flags_read_only(&self.flags) {
            return true;
        }
        let batches: Vec<PendingPush> = {
            let shared = lock(&self.shared);
            in_flight.retain(|id| shared.pending.iter().any(|p| &p.batch_id == id));
            if shared.quota_blocked || shared.rejecting > 0 || shared.closed {
                return true;
            }
            shared
                .pending
                .iter()
                .filter(|p| !in_flight.contains(&p.batch_id))
                .cloned()
                .collect()
        };
        for push in batches {
            match ensure_durable(&self.shared, self.sink.as_ref(), &push) {
                DurablePush::Ready => {}
                DurablePush::Skip => break,
                DurablePush::Failed => return false,
            }
            let frame = wire::encode(
                self.push_kind(),
                &wire::PushHeader {
                    batch_id: &push.batch_id,
                },
                &push.bytes,
            );
            if pipe.tx.send(frame).await.is_err() {
                return false;
            }
            in_flight.insert(push.batch_id);
        }
        true
    }

    fn handle_frame(&self, frame: wire::WireFrame) -> bool {
        self.handle_frame_with_replay(frame, false)
    }

    fn handle_frame_with_replay(&self, frame: wire::WireFrame, replay: bool) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        if frame.kind == frame_type::RELAY {
            tracing::trace!(replay, "chat2 frame in: relay");
        } else {
            tracing::debug!(kind = frame.kind, replay, "chat2 frame in");
        }
        match frame.kind {
            frame_type::ROW => {
                let Ok(row) = serde_json::from_value::<wire::RowHeader>(frame.header) else {
                    return false;
                };
                let replay = replay || lock(&self.shared).replaying_gap;
                apply_remote_row(
                    &self.shared,
                    self.sink.as_ref(),
                    &frame.payload,
                    row.seq,
                    replay,
                );
                let _ = self.events.send(ChatEvent::Applied);
            }
            frame_type::ACK => {
                let Ok(ack) = serde_json::from_value::<wire::AckHeader>(frame.header) else {
                    return false;
                };
                let mut shared = lock(&self.shared);
                let still_pending = shared.rejecting == 0
                    && shared.pending.iter().any(|p| p.batch_id == ack.batch_id);
                if !still_pending {
                    tracing::debug!(
                        batch_id = %ack.batch_id,
                        seq = ack.seq,
                        "chat2: ignoring late ack for batch no longer in active pending queue"
                    );
                    return true;
                }
                if self.sink.acknowledge_update(&ack.batch_id).is_ok() {
                    shared.pending.retain(|p| p.batch_id != ack.batch_id);
                } else {
                    shared.retry_at = Some(self.env.now() + QUOTA_RETRY);
                }
                if ack.seq > shared.cursor + 1 && shared.relay_parked {
                } else if ack.seq > shared.cursor + 1 {
                    shared.gap_repair = true;
                    shared.row_gap_generation = shared.row_gap_generation.wrapping_add(1);
                    tracing::warn!(
                        seq = ack.seq,
                        cursor = shared.cursor,
                        "chat2: ack gap detected; holding cursor and requesting backfill"
                    );
                } else {
                    shared.cursor = shared.cursor.max(ack.seq);
                }
                let cursor = shared.cursor;
                if shared.quota_blocked {
                    if shared.pending.is_empty() {
                        shared.quota_blocked = false;
                    } else {
                        shared.retry_at = Some(self.env.now());
                    }
                }
                drop(shared);
                self.sink.advance_cursor(cursor);
                let _ = self.events.send(ChatEvent::Applied);
            }
            frame_type::QUEUED if self.relay.is_some() => {
                let Some(batch_id) = frame.header["batchId"].as_str() else {
                    return false;
                };
                let mut shared = lock(&self.shared);
                let still_pending = shared.rejecting == 0
                    && shared.pending.iter().any(|p| p.batch_id == batch_id);
                if !still_pending {
                    tracing::debug!(
                        batch_id,
                        "chat2: ignoring late queued ack for batch no longer in active pending queue"
                    );
                    return true;
                }
                if self.sink.acknowledge_update(batch_id).is_ok() {
                    shared.pending.retain(|p| p.batch_id != batch_id);
                } else {
                    shared.retry_at = Some(self.env.now() + QUOTA_RETRY);
                }
                if shared.quota_blocked {
                    if shared.pending.is_empty() {
                        shared.quota_blocked = false;
                    } else {
                        shared.retry_at = Some(self.env.now());
                    }
                }
                drop(shared);
                let _ = self.events.send(ChatEvent::Applied);
            }
            kind if self.relay.is_some() && wire::is_relay_frame(kind) => {
                if let Some(relay) = &self.relay {
                    relay.room_frame(frame);
                }
            }
            frame_type::PRESENCE => {
                if let Ok(header) =
                    serde_json::from_value::<wire::PresenceInHeader>(frame.header.clone())
                {
                    let payload_json = serde_json::from_slice::<serde_json::Value>(&frame.payload)
                        .ok();
                    let payload_str = |key: &str| {
                        payload_json
                            .as_ref()
                            .and_then(|v| v.get(key))
                            .and_then(|v| v.as_str())
                            .map(ToOwned::to_owned)
                    };
                    let user_id = header
                        .user_id
                        .clone()
                        .or_else(|| payload_str("userId"))
                        .unwrap_or_default();
                    let device_id = if header.device.is_empty() {
                        payload_str("deviceId").unwrap_or_default()
                    } else {
                        header.device
                    };
                    let state_raw = header.state.clone().or_else(|| payload_str("state"));
                    let state = match state_raw {
                        Some(raw) => serde_json::from_value::<cielon_proto::PresenceState>(
                            serde_json::Value::String(raw),
                        )
                        .unwrap_or(cielon_proto::PresenceState::Unknown),
                        None => cielon_proto::PresenceState::Viewing,
                    };
                    let role = header
                        .role
                        .clone()
                        .or_else(|| payload_str("role"))
                        .map(|raw| {
                            serde_json::from_value::<cielon_proto::ShareRole>(
                                serde_json::Value::String(raw),
                            )
                            .unwrap_or(cielon_proto::ShareRole::Unknown)
                        });
                    let key_user = if user_id.is_empty() {
                        device_id.clone()
                    } else {
                        user_id.clone()
                    };
                    let now = now_unix_ms();
                    let mut shared = lock(&self.shared);
                    if state == cielon_proto::PresenceState::Left {
                        shared.presence.remove(&(key_user.clone(), device_id.clone()));
                        shared.presence_hw.remove(&(key_user, device_id));
                    } else {
                        let member_key = (key_user.clone(), device_id.clone());
                        let prev = shared.presence.get(&member_key);
                        let mut hw = shared
                            .presence_hw
                            .get(&member_key)
                            .copied()
                            .unwrap_or_else(|| PresenceSeqHw {
                                viewport_seq: prev
                                    .and_then(|p| p.viewport.as_ref())
                                    .and_then(|v| v.seq)
                                    .unwrap_or(0),
                                pointer_seq: prev
                                    .and_then(|p| p.pointer.as_ref())
                                    .map(|p| p.seq)
                                    .unwrap_or(0),
                                pointer_cleared: false,
                            });
                        let payload_obj = payload_json.as_ref().and_then(|v| v.as_object());

                        let next_viewport = match payload_obj.and_then(|o| o.get("viewport")) {
                            Some(serde_json::Value::Null) => None,
                            Some(val) => {
                                match serde_json::from_value::<cielon_proto::PresenceViewport>(val.clone()) {
                                    Ok(vp) => {
                                        let next_seq = vp.seq.unwrap_or(0);
                                        if hw.viewport_seq > 0 && next_seq > 0 && next_seq < hw.viewport_seq {
                                            prev.and_then(|p| p.viewport.clone())
                                        } else {
                                            if next_seq > hw.viewport_seq {
                                                hw.viewport_seq = next_seq;
                                            }
                                            Some(vp)
                                        }
                                    }
                                    Err(_) => prev.and_then(|p| p.viewport.clone()),
                                }
                            }
                            None => prev.and_then(|p| p.viewport.clone()),
                        };

                        let prev_active_pointer = prev
                            .and_then(|p| p.pointer.clone())
                            .filter(|ptr| ptr.expires_at > now);
                        let next_pointer = match payload_obj.and_then(|o| o.get("pointer")) {
                            Some(serde_json::Value::Null) => {
                                hw.pointer_cleared = true;
                                None
                            }
                            Some(val) => {
                                match serde_json::from_value::<cielon_proto::PresencePointer>(val.clone()) {
                                    Ok(ptr) => {
                                        if ptr.expires_at <= 0 || ptr.expires_at <= now {
                                            if ptr.seq > hw.pointer_seq {
                                                hw.pointer_seq = ptr.seq;
                                                hw.pointer_cleared = true;
                                            }
                                            None
                                        } else if ptr.seq > 0 && hw.pointer_seq > 0 && ptr.seq < hw.pointer_seq {
                                            prev_active_pointer
                                        } else if ptr.seq > 0 && hw.pointer_seq > 0 && ptr.seq == hw.pointer_seq {
                                            if !hw.pointer_cleared
                                                && prev_active_pointer
                                                    .as_ref()
                                                    .is_some_and(|p| p.seq == ptr.seq)
                                            {
                                                prev_active_pointer
                                            } else {
                                                None
                                            }
                                        } else {
                                            if ptr.seq > hw.pointer_seq {
                                                hw.pointer_seq = ptr.seq;
                                            }
                                            hw.pointer_cleared = false;
                                            Some(ptr)
                                        }
                                    }
                                    Err(_) => prev_active_pointer,
                                }
                            }
                            None => prev_active_pointer,
                        };

                        let next_open_door = match payload_obj.and_then(|o| o.get("openDoor")) {
                            Some(serde_json::Value::Bool(true)) => Some(true),
                            Some(serde_json::Value::Bool(false)) | Some(serde_json::Value::Null) => None,
                            _ => prev.and_then(|p| p.open_door),
                        };
                        let next_typing_draft = if state != cielon_proto::PresenceState::Typing {
                            None
                        } else {
                            match payload_obj.and_then(|o| o.get("typingDraft")) {
                                Some(serde_json::Value::String(s)) => sanitize_typing_draft(s),
                                _ => None,
                            }
                        };

                        shared.presence_hw.insert(member_key.clone(), hw);
                        shared.presence.insert(
                            member_key,
                            cielon_proto::PresenceMember {
                                user_id,
                                device_id,
                                state,
                                role,
                                updated_at: header.at,
                                viewport: next_viewport,
                                pointer: next_pointer,
                                open_door: next_open_door,
                                typing_draft: next_typing_draft,
                            },
                        );
                    }
                }
                let _ = self.events.send(ChatEvent::Presence);
            }
            frame_type::COMMENT_EVENT => {
                if let Some(ev) = wire::parse_comment_event(&frame) {
                    let merged = {
                        let mut shared = lock(&self.shared);
                        shared.comments_head_seq =
                            shared.comments_head_seq.max(ev.comment.watermark());
                        let merged = cielon_proto::merge_session_comment(
                            shared.comments.get(&ev.comment.id),
                            ev.comment,
                        );
                        if let Some(ref comment) = merged {
                            shared.comments.insert(comment.id.clone(), comment.clone());
                        }
                        merged
                    };
                    if let Some(comment) = merged {
                        let _ = self.events.send(ChatEvent::CommentEvent {
                            op: ev.op,
                            comment,
                        });
                    }
                }
            }
            frame_type::COMMENTS_SYNC => {
                if let Some(sync) = wire::parse_comments_sync(&frame) {
                    let mut batch_head = sync.head_seq;
                    let mut accepted = Vec::new();
                    {
                        let mut shared = lock(&self.shared);
                        shared.comments_reconciled = true;
                        shared.comments_head_seq = shared.comments_head_seq.max(sync.head_seq);
                        shared.comments_reconciled_seq =
                            shared.comments_reconciled_seq.max(sync.head_seq);
                        for comment in sync.comments {
                            let watermark = comment.watermark();
                            batch_head = batch_head.max(watermark);
                            shared.comments_head_seq = shared.comments_head_seq.max(watermark);
                            shared.comments_reconciled_seq =
                                shared.comments_reconciled_seq.max(watermark);
                            if let Some(merged) = cielon_proto::merge_session_comment(
                                shared.comments.get(&comment.id),
                                comment,
                            ) {
                                shared.comments.insert(merged.id.clone(), merged.clone());
                                accepted.push(merged);
                            }
                        }
                    }
                    let _ = self.events.send(ChatEvent::CommentsSync {
                        head_seq: batch_head,
                        comments: accepted,
                    });
                }
            }
            frame_type::REACTION_EVENT => {
                if let Some(ev) = wire::parse_reaction_event(&frame) {
                    let merged = {
                        let mut shared = lock(&self.shared);
                        shared.reactions_head_seq =
                            shared.reactions_head_seq.max(ev.reaction.watermark());
                        let key = ev.reaction.key();
                        let merged = cielon_proto::merge_message_reaction(
                            shared.reactions.get(&key),
                            ev.reaction,
                        );
                        if let Some(ref reaction) = merged {
                            shared.reactions.insert(key, reaction.clone());
                        }
                        merged
                    };
                    if let Some(reaction) = merged {
                        let _ = self.events.send(ChatEvent::ReactionEvent {
                            op: ev.op,
                            reaction,
                        });
                    }
                }
            }
            frame_type::REACTIONS_SYNC => {
                if let Some(sync) = wire::parse_reactions_sync(&frame) {
                    let mut batch_head = sync.head_seq;
                    let mut accepted = Vec::new();
                    {
                        let mut shared = lock(&self.shared);
                        shared.reactions_reconciled = true;
                        shared.reactions_head_seq = shared.reactions_head_seq.max(sync.head_seq);
                        shared.reactions_reconciled_seq =
                            shared.reactions_reconciled_seq.max(sync.head_seq);
                        for reaction in sync.reactions {
                            let watermark = reaction.watermark();
                            batch_head = batch_head.max(watermark);
                            shared.reactions_head_seq = shared.reactions_head_seq.max(watermark);
                            shared.reactions_reconciled_seq =
                                shared.reactions_reconciled_seq.max(watermark);
                            let key = reaction.key();
                            if let Some(merged) = cielon_proto::merge_message_reaction(
                                shared.reactions.get(&key),
                                reaction,
                            ) {
                                shared.reactions.insert(key, merged.clone());
                                accepted.push(merged);
                            }
                        }
                    }
                    let _ = self.events.send(ChatEvent::ReactionsSync {
                        head_seq: batch_head,
                        reactions: accepted,
                    });
                }
            }
            frame_type::PROPOSAL_EVENT => {
                if let Some(ev) = wire::parse_proposal_event(&frame) {
                    let (merged, room_head) = {
                        let mut shared = lock(&self.shared);
                        shared.proposals_head_seq =
                            shared.proposals_head_seq.max(ev.proposal.watermark());
                        shared.proposals_room_head_seq =
                            shared.proposals_room_head_seq.max(ev.current_room_head_seq);
                        let id = ev.proposal.id.clone();
                        let merged = cielon_proto::merge_session_proposal(
                            shared.proposals.get(&id),
                            ev.proposal,
                        );
                        if let Some(ref proposal) = merged {
                            shared.proposals.insert(id, proposal.clone());
                        }
                        let room_head = shared
                            .proposals_room_head_seq
                            .max(shared.server.as_ref().map_or(0, |s| s.head_seq))
                            .max(shared.cursor);
                        (merged, room_head)
                    };
                    if let Some(proposal) = merged {
                        let _ = self.events.send(ChatEvent::ProposalEvent {
                            op: ev.op,
                            proposal,
                            current_room_head_seq: room_head,
                        });
                    }
                }
            }
            frame_type::PROPOSALS_SYNC => {
                if let Some(sync) = wire::parse_proposals_sync(&frame) {
                    let mut batch_head = sync.head_seq;
                    let mut accepted = Vec::new();
                    let room_head = {
                        let mut shared = lock(&self.shared);
                        shared.proposals_reconciled = true;
                        shared.proposals_head_seq = shared.proposals_head_seq.max(sync.head_seq);
                        shared.proposals_reconciled_seq =
                            shared.proposals_reconciled_seq.max(sync.head_seq);
                        shared.proposals_room_head_seq =
                            shared.proposals_room_head_seq.max(sync.current_room_head_seq);
                        for proposal in sync.proposals {
                            let watermark = proposal.watermark();
                            batch_head = batch_head.max(watermark);
                            shared.proposals_head_seq = shared.proposals_head_seq.max(watermark);
                            shared.proposals_reconciled_seq =
                                shared.proposals_reconciled_seq.max(watermark);
                            let id = proposal.id.clone();
                            if let Some(merged) = cielon_proto::merge_session_proposal(
                                shared.proposals.get(&id),
                                proposal,
                            ) {
                                shared.proposals.insert(id, merged.clone());
                                accepted.push(merged);
                            }
                        }
                        shared
                            .proposals_room_head_seq
                            .max(shared.server.as_ref().map_or(0, |s| s.head_seq))
                            .max(shared.cursor)
                    };
                    let _ = self.events.send(ChatEvent::ProposalsSync {
                        head_seq: batch_head,
                        current_room_head_seq: room_head,
                        proposals: accepted,
                    });
                }
            }
            frame_type::CONTROL_GRANT_EVENT => {
                if let Some(grant) = wire::parse_control_grant_event(&frame) {
                    let merged = {
                        let mut shared = lock(&self.shared);
                        shared.control_grants_head_seq =
                            shared.control_grants_head_seq.max(grant.watermark());
                        let id = grant.id.clone();
                        let merged = cielon_proto::merge_control_grant(
                            shared.control_grants.get(&id),
                            grant,
                        );
                        if let Some(ref g) = merged {
                            shared.control_grants.insert(id, g.clone());
                        }
                        merged
                    };
                    if let Some(grant) = merged {
                        let _ = self.events.send(ChatEvent::ControlGrantEvent { grant });
                    }
                }
            }
            frame_type::CONTROL_GRANTS_SYNC => {
                if let Some(sync) = wire::parse_control_grants_sync(&frame) {
                    let mut batch_head = sync.head_seq;
                    let mut accepted = Vec::new();
                    let supported = {
                        let mut shared = lock(&self.shared);
                        shared.control_grants_reconciled = true;
                        shared.control_grants_head_seq =
                            shared.control_grants_head_seq.max(sync.head_seq);
                        shared.control_grants_reconciled_seq =
                            shared.control_grants_reconciled_seq.max(sync.head_seq);
                        if sync.supports_control_grants.is_some() {
                            shared.control_grants_supported = sync.supports_control_grants;
                        }
                        for grant in sync.grants {
                            let watermark = grant.watermark();
                            batch_head = batch_head.max(watermark);
                            shared.control_grants_head_seq =
                                shared.control_grants_head_seq.max(watermark);
                            shared.control_grants_reconciled_seq =
                                shared.control_grants_reconciled_seq.max(watermark);
                            let id = grant.id.clone();
                            if let Some(merged) = cielon_proto::merge_control_grant(
                                shared.control_grants.get(&id),
                                grant,
                            ) {
                                shared.control_grants.insert(id, merged.clone());
                                accepted.push(merged);
                            }
                        }
                        shared.control_grants_supported
                    };
                    let _ = self.events.send(ChatEvent::ControlGrantsSync {
                        head_seq: batch_head,
                        supports_control_grants: supported,
                        grants: accepted,
                    });
                }
            }
            frame_type::DRIVER_CMD_BROADCAST => {
                if let Some(author) = wire::parse_driver_cmd_broadcast(&frame) {
                    lock(&self.shared)
                        .command_authors
                        .insert(author.command_id.clone(), author.clone());
                    let _ = self.events.send(ChatEvent::DriverCommand(author));
                }
            }
            frame_type::ROWS_DONE => {
                let mut shared = lock(&self.shared);
                shared.replaying_gap = false;
                shared.rows_req_outstanding = false;
            }
            frame_type::PROBE_OK => {
                if let Ok(probe) = serde_json::from_value::<wire::ProbeOkHeader>(frame.header) {
                    let mut shared = lock(&self.shared);
                    if let Some(server) = &mut shared.server {
                        server.head_seq = server.head_seq.max(probe.head_seq);
                    }
                    // A missing final row has no later sequence gap to trigger
                    // recovery. Reuse the bounded wake catch-up on this socket.
                    if flags_read_only(&self.flags)
                        && probe.head_seq > shared.cursor
                        && !shared.relay_parked
                        && !shared.rows_req_outstanding
                        && shared.refresh_requested == shared.refresh_completed
                    {
                        shared.refresh_requested += 1;
                    }
                }
            }
            frame_type::STATE => {
                if let Ok(state) = serde_json::from_value::<wire::StateHeader>(frame.header) {
                    let was_effective_ro = flags_read_only(&self.flags);
                    let ro = state_is_read_only(&state);
                    self.flags.server_frozen.store(
                        state_is_locked(&state),
                        std::sync::atomic::Ordering::Release,
                    );
                    self.flags
                        .server_read_only
                        .store(ro, std::sync::atomic::Ordering::Release);
                    let now_effective_ro = flags_read_only(&self.flags);
                    let mut shared = lock(&self.shared);
                    shared.server = Some(state);
                    if !frame.payload.is_empty() && shared.room_frontier != frame.payload {
                        shared.room_frontier = frame.payload.to_vec();
                        shared.parked_checkpoint_tried = false;
                    }
                    let should_nudge =
                        was_effective_ro && !now_effective_ro && !shared.pending.is_empty();
                    drop(shared);
                    if should_nudge {
                        let _ = self.nudge.try_send(());
                    }
                }
                if !frame.payload.is_empty() {
                    self.sink.observe_checkpoint_frontier(&frame.payload);
                }
            }
            frame_type::ERROR => {
                self.flags.rejected.fetch_add(1, Relaxed);
                let code = frame.header["code"].as_str().unwrap_or("?").to_string();
                let message = frame.header["message"].as_str().unwrap_or("").to_string();
                let batch_id = frame.header["batchId"].as_str().unwrap_or("");
                match code.as_str() {
                    "too_large" | "empty" | "bad_push" if !batch_id.is_empty() => {
                        if !reject_permanent_batch(
                            &self.shared,
                            &self.rejection_done,
                            self.sink.as_ref(),
                            &self.flags,
                            &self.events,
                            &self.env,
                            &code,
                            batch_id,
                            false,
                        ) {
                            return false;
                        }
                    }
                    "quota" => {
                        let mut shared = lock(&self.shared);
                        shared.quota_blocked = true;
                        shared.retry_at = Some(self.env.now() + QUOTA_RETRY);
                    }
                    "read_only" => {
                        self.flags
                            .server_read_only
                            .store(true, std::sync::atomic::Ordering::Release);
                        self.flags
                            .control_grant_writable
                            .store(false, std::sync::atomic::Ordering::Release);
                    }
                    "frozen" => {
                        self.flags
                            .server_frozen
                            .store(true, std::sync::atomic::Ordering::Release);
                        self.flags
                            .server_read_only
                            .store(true, std::sync::atomic::Ordering::Release);
                    }
                    _ => {}
                }
                tracing::warn!(code, message, "chat2: server rejected a frame");
            }
            other => {
                tracing::debug!(kind = other, "chat2: ignoring unknown frame type");
            }
        }
        true
    }
}

async fn fetch_once(
    gate: Arc<tokio::sync::Mutex<()>>,
    fetcher: Arc<dyn CheckpointFetcher>,
    sink: Arc<dyn ChatDocSink>,
    frontier: Vec<u8>,
    repair: bool,
) -> Result<(tokio::sync::OwnedMutexGuard<()>, Option<Vec<u8>>), SyncError> {
    let held = gate.lock_owned().await;
    if !repair && sink.contains_frontier(&frontier) {
        return Ok((held, None));
    }
    let bytes = fetcher.fetch().await?;
    Ok((held, Some(bytes)))
}

fn log_relay_out(frame: &[u8], stage: &str) -> bool {
    let kind = frame.first().copied().unwrap_or(0);
    if kind == frame_type::RELAY {
        tracing::trace!(stage, "chat2 frame out: relay");
    } else {
        tracing::debug!(kind, stage, "chat2 frame out");
    }
    true
}

async fn recv_relay(rx: &mut Option<mpsc::Receiver<Vec<u8>>>) -> Option<Vec<u8>> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn recv_relay_event(
    rx: &mut Option<broadcast::Receiver<crate::chat_relay::RelayEvent>>,
) -> Result<crate::chat_relay::RelayEvent, broadcast::error::RecvError> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests;
