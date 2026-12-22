use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cielon_proto::view::{Indicator, effective_indicator};
use cielon_proto::{Chat, ConnectivityState, HarnessUpdatePhase, HarnessUpdateStatus, Session};

static ENABLED: AtomicBool = AtomicBool::new(false);

const DONE_SETTLE: chrono::Duration = chrono::Duration::seconds(2);

pub fn enable() {
    ENABLED.store(true, Ordering::SeqCst);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ping {
    Done,
    Request,
    Attention,
}

#[derive(Debug, Clone)]
pub struct SessionNotificationState {
    indicator: Indicator,
    last_completed_turn: Option<String>,
    fresh: bool,
}

impl SessionNotificationState {
    pub fn new(session: &Session, now: chrono::DateTime<chrono::Utc>) -> Self {
        Self {
            indicator: effective_indicator(Some(session), now),
            last_completed_turn: session.last_completed_turn.clone(),
            fresh: now
                .signed_duration_since(session.updated_at)
                .num_milliseconds()
                <= cielon_proto::view::SESSION_STALE_MS,
        }
    }

    pub fn ping_since(&self, prev: &Self, send_pending: bool) -> Option<Ping> {
        if self.indicator == Indicator::Errored && prev.indicator != Indicator::Errored {
            return Some(Ping::Attention);
        }
        if self.indicator == Indicator::AwaitingInput && prev.indicator != Indicator::AwaitingInput
        {
            return Some(Ping::Request);
        }
        if !send_pending
            && self.fresh
            && self.last_completed_turn.is_some()
            && self.last_completed_turn != prev.last_completed_turn
        {
            return Some(Ping::Done);
        }
        None
    }
}

pub fn connectivity_ping_since(
    current: ConnectivityState,
    previous: ConnectivityState,
) -> Option<Ping> {
    let degraded = matches!(
        current,
        ConnectivityState::Offline | ConnectivityState::Reconnecting
    );
    let was_degraded = matches!(
        previous,
        ConnectivityState::Offline | ConnectivityState::Reconnecting
    );
    (degraded && !was_degraded).then_some(Ping::Attention)
}

#[derive(Debug, Default)]
pub struct ConnectivityNotificationState {
    previous: Option<ConnectivityState>,
    first_observed_at: Option<Instant>,
    armed: bool,
}

impl ConnectivityNotificationState {
    const STARTUP_QUIET: Duration = Duration::from_secs(5);

    pub fn update(
        &mut self,
        current: ConnectivityState,
        observed: bool,
        now: Instant,
    ) -> Option<Ping> {
        if !observed {
            *self = Self::default();
            return None;
        }
        let first = *self.first_observed_at.get_or_insert(now);
        let previous = self.previous.replace(current);
        if !self.armed {
            if now.duration_since(first) >= Self::STARTUP_QUIET {
                self.armed = true;
                return previous.and_then(|previous| connectivity_ping_since(current, previous));
            }
            return None;
        }
        previous.and_then(|previous| connectivity_ping_since(current, previous))
    }
}

#[derive(Clone, Default)]
pub struct ViewportFocus(Arc<Mutex<HashMap<String, Instant>>>);

impl ViewportFocus {
    pub const TTL: Duration = Duration::from_secs(45);

    pub fn set(&self, viewport: &str, focused: bool) {
        self.set_at(viewport, focused, Instant::now());
    }

    fn set_at(&self, viewport: &str, focused: bool, now: Instant) {
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if focused {
            map.insert(viewport.to_owned(), now);
        } else {
            map.remove(viewport);
        }
    }

    pub fn any(&self) -> bool {
        self.any_at(Instant::now())
    }

    fn any_at(&self, now: Instant) -> bool {
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, at| now.saturating_duration_since(*at) < Self::TTL);
        !map.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Prefs {
    enabled: bool,
    background_only: bool,
    agent_updates: bool,
}

impl Prefs {
    fn read(data_dir: &Path) -> Self {
        let value = std::fs::read(data_dir.join("ui-settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        Self::from_value(value.as_ref())
    }

    fn from_value(value: Option<&serde_json::Value>) -> Self {
        let flag = |key: &str| {
            value
                .and_then(|v| v.get(key))
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        };
        let streamer_mode = value
            .and_then(|v| v.get("streamerMode"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Self {
            enabled: flag("notificationsEnabled") && !streamer_mode,
            background_only: flag("notificationsBackgroundOnly"),
            agent_updates: flag("agentUpdateNotifications") && !streamer_mode,
        }
    }
}

pub(crate) fn asked_outcome(
    prefs_enabled: bool,
    background_only: bool,
    focused: bool,
    desktop: bool,
) -> &'static str {
    if !desktop {
        "unavailable"
    } else if !prefs_enabled {
        "off"
    } else if background_only && focused {
        "held"
    } else {
        "posted"
    }
}

pub(crate) fn post_asked(
    data_dir: &Path,
    focus: &ViewportFocus,
    title: &str,
    body: &str,
    target: Option<&str>,
) -> &'static str {
    let prefs = Prefs::read(data_dir);
    let outcome = asked_outcome(prefs.enabled, prefs.background_only, focus.any(), enabled());
    if outcome == "posted" {
        cielon_notify::post(title, body, target);
    }
    outcome
}

pub(crate) fn post_for(
    data_dir: &Path,
    focus: &ViewportFocus,
    source: &str,
    title: &str,
    body: &str,
    session: Option<&str>,
) -> &'static str {
    static PACE: std::sync::LazyLock<Mutex<HashMap<String, std::collections::VecDeque<Instant>>>> =
        std::sync::LazyLock::new(Default::default);
    let body: String = body.chars().take(500).collect();
    let paced = {
        let mut pace = PACE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !asked_in_time(pace.entry(source.to_owned()).or_default(), Instant::now())
    };
    if paced {
        return "paced";
    }
    let target = session.filter(|s| !s.is_empty() && s.len() <= 200);
    post_asked(data_dir, focus, title, &body, target)
}

pub(crate) fn asked_in_time(
    history: &mut std::collections::VecDeque<Instant>,
    now: Instant,
) -> bool {
    while history
        .front()
        .is_some_and(|at| now.duration_since(*at) >= Duration::from_secs(60))
    {
        history.pop_front();
    }
    let apart = history
        .back()
        .is_none_or(|at| now.duration_since(*at) >= ASKED_APART);
    if apart && history.len() < ASKED_PER_MINUTE {
        history.push_back(now);
        return true;
    }
    false
}

pub(crate) const ASKED_PER_MINUTE: usize = 4;
pub(crate) const ASKED_APART: Duration = Duration::from_secs(5);

const VERSIONLESS: &str = "versionless";

fn versionless_key(device: &str, harness: cielon_proto::HarnessId) -> String {
    format!("{device}:{harness:?}:{VERSIONLESS}")
}

fn update_key(device: &str, status: &HarnessUpdateStatus) -> Option<String> {
    if status.phase != HarnessUpdatePhase::Available {
        return None;
    }
    Some(match status.latest_version.as_deref() {
        Some(version) => format!("{device}:{:?}:{version}", status.harness),
        None => versionless_key(device, status.harness),
    })
}

type Post = Box<dyn Fn(&str, &str, Option<&str>) + Send>;

struct Notifier {
    data_dir: PathBuf,
    device: String,
    focus: ViewportFocus,
    post: Post,
    baselines: HashMap<String, SessionNotificationState>,
    settling: HashMap<String, (String, chrono::DateTime<chrono::Utc>)>,
    connectivity: ConnectivityNotificationState,
    updates_seen: HashSet<String>,
    seen_org_notifications: HashSet<String>,
}

impl Notifier {
    fn new(data_dir: PathBuf, device: String, focus: ViewportFocus, post: Post) -> Self {
        Self {
            data_dir,
            device,
            focus,
            post,
            baselines: HashMap::new(),
            settling: HashMap::new(),
            connectivity: ConnectivityNotificationState::default(),
            updates_seen: HashSet::new(),
            seen_org_notifications: HashSet::new(),
        }
    }

    fn org_notification(
        &mut self,
        notif: &cielon_proto::OrgNotification,
        current_user_id: Option<&str>,
        current_org_id: Option<&str>,
    ) {
        if notif.kind != "pending_decision"
            && (current_user_id.is_some_and(|me| !me.is_empty() && notif.actor_user_id == me)
                || (!notif.recipient_user_id.is_empty()
                    && notif.actor_user_id == notif.recipient_user_id))
        {
            return;
        }
        if notif.read_at.is_some() {
            return;
        }
        if !self.seen_org_notifications.insert(notif.id.clone()) {
            return;
        }
        let payload_id = |keys: &[&str]| -> Option<String> {
            keys.iter()
                .find_map(|key| notif.payload.get(*key))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= cielon_notify::MAX_NOTIFICATION_ID_LEN)
                .map(str::to_owned)
        };
        let (title, body, comment_id, message_id) = match notif.kind.as_str() {
            "share_invited" => {
                let chat_title = notif
                    .payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let role = notif
                    .payload
                    .get("role")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let body = match (chat_title, role) {
                    (Some(t), Some(r)) => format!("{t} ({r})"),
                    (Some(t), None) => t.to_string(),
                    (None, Some(r)) => format!("Invited as {r}"),
                    (None, None) => "You were invited to a shared session".to_string(),
                };
                ("Shared session invite", body, None, None)
            }
            "mention" => {
                let preview = notif
                    .payload
                    .get("bodyPreview")
                    .or_else(|| notif.payload.get("body"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let body = preview
                    .unwrap_or("Someone @mentioned you in a shared session")
                    .to_string();
                let comment_id = payload_id(&["commentId", "comment_id"]);
                let message_id = payload_id(&[
                    "replyToMessageId",
                    "reply_to_message_id",
                    "messageId",
                    "message_id",
                ]);
                ("Mentioned in session", body, comment_id, message_id)
            }
            "review_request" => {
                let preview = notif
                    .payload
                    .get("bodyPreview")
                    .or_else(|| notif.payload.get("anchorLabel"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let body = preview
                    .unwrap_or("Someone requested your review in a shared session")
                    .to_string();
                let comment_id = payload_id(&["commentId", "comment_id"]);
                let message_id = payload_id(&[
                    "replyToMessageId",
                    "reply_to_message_id",
                    "messageId",
                    "message_id",
                ]);
                ("Review requested", body, comment_id, message_id)
            }
            "pending_decision" => {
                let is_approval = notif
                    .payload
                    .get("decisionKind")
                    .and_then(|v| v.as_str())
                    == Some("approval");
                let title = if is_approval {
                    "Approval needed"
                } else {
                    "Decision needed"
                };
                let preview = notif
                    .payload
                    .get("bodyPreview")
                    .or_else(|| notif.payload.get("toolName"))
                    .or_else(|| notif.payload.get("title"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let body = preview
                    .unwrap_or("A shared session is waiting on your decision")
                    .to_string();
                let message_id = payload_id(&[
                    "replyToMessageId",
                    "reply_to_message_id",
                    "messageId",
                    "message_id",
                ]);
                (title, body, None, message_id)
            }
            _ => return,
        };
        if self.allowed().is_none() {
            return;
        }
        let org_id = payload_id(&["orgId", "org_id"]).or_else(|| {
            current_org_id
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= cielon_notify::MAX_NOTIFICATION_ID_LEN)
                .map(str::to_owned)
        });
        let target = notif
            .chat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|chat_id| {
                cielon_notify::encode_notification_target(&cielon_notify::NotificationTarget {
                    chat_id: chat_id.to_owned(),
                    comment_id,
                    message_id,
                    org_id,
                })
            });
        (self.post)(title, &body, target.as_deref());
    }

    fn allowed(&self) -> Option<Prefs> {
        let prefs = Prefs::read(&self.data_dir);
        (prefs.enabled && !(prefs.background_only && self.focus.any())).then_some(prefs)
    }

    fn sessions(
        &mut self,
        sessions: &[Session],
        chats: &[Chat],
        now: chrono::DateTime<chrono::Utc>,
    ) {
        let mut due = Vec::new();
        for session in sessions {
            let status = SessionNotificationState::new(session, now);
            let chat = chats.iter().find(|chat| chat.id == session.chat_id);
            let prev = self
                .baselines
                .insert(session.chat_id.clone(), status.clone());
            if !chat.is_some_and(Chat::is_top_level) {
                continue;
            }
            if status.indicator != Indicator::None {
                self.settling.remove(&session.chat_id);
            }
            if let Some(prev) = prev
                && let Some(ping) = status.ping_since(&prev, false)
            {
                let title = chat
                    .and_then(|chat| chat.title.clone())
                    .unwrap_or_else(|| "New session".into());
                match ping {
                    Ping::Done if status.indicator == Indicator::Working => {}
                    Ping::Done => {
                        self.settling
                            .insert(session.chat_id.clone(), (title, now + DONE_SETTLE));
                    }
                    _ => due.push((title, ping, session.chat_id.clone())),
                }
            }
        }
        self.post_due(due);
    }

    fn next_settled(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.settling.values().map(|(_, at)| *at).min()
    }

    fn flush(&mut self, now: chrono::DateTime<chrono::Utc>) {
        let stood: Vec<String> = self
            .settling
            .iter()
            .filter(|(_, (_, at))| *at <= now)
            .map(|(chat, _)| chat.clone())
            .collect();
        let due = stood
            .into_iter()
            .filter_map(|chat| {
                let (title, _) = self.settling.remove(&chat)?;
                Some((title, Ping::Done, chat))
            })
            .collect();
        self.post_due(due);
    }

    fn post_due(&mut self, due: Vec<(String, Ping, String)>) {
        if due.is_empty() || self.allowed().is_none() {
            return;
        }
        for (title, ping, chat_id) in due {
            let body = match ping {
                Ping::Done => "Run finished",
                Ping::Request => "Waiting on your input",
                Ping::Attention => "Run failed",
            };
            tracing::info!(chat = %chat_id, body, "desktop banner");
            (self.post)(&title, body, Some(&chat_id));
        }
    }

    fn connectivity(&mut self, state: ConnectivityState, now: Instant) {
        if self.connectivity.update(state, true, now).is_none() || self.allowed().is_none() {
            return;
        }
        let body = match state {
            ConnectivityState::Offline => "Your device is offline",
            _ => "Cielon is trying to reconnect",
        };
        (self.post)("Connection unavailable", body, None);
    }

    fn unseen_updates(&mut self, statuses: &[HarnessUpdateStatus]) -> Vec<String> {
        for status in statuses {
            if matches!(
                status.phase,
                HarnessUpdatePhase::Current | HarnessUpdatePhase::Updated
            ) {
                self.updates_seen
                    .remove(&versionless_key(&self.device, status.harness));
            }
        }
        statuses
            .iter()
            .filter_map(|status| update_key(&self.device, status))
            .filter(|key| !self.updates_seen.contains(key))
            .collect()
    }

    fn updates(&mut self, statuses: &[HarnessUpdateStatus]) {
        let new = self.unseen_updates(statuses);
        if new.is_empty() {
            return;
        }
        let count = new.len();
        self.updates_seen.extend(new);
        if !self.allowed().is_some_and(|prefs| prefs.agent_updates) {
            return;
        }
        let body = if count == 1 {
            "A coding agent update is ready"
        } else {
            "Coding agent updates are ready"
        };
        (self.post)(
            &format!(
                "{count} agent update{} available",
                if count == 1 { "" } else { "s" }
            ),
            body,
            Some(cielon_notify::AGENT_UPDATES_TARGET),
        );
    }
}

pub(crate) fn spawn(core: &crate::EngineCore, data_dir: PathBuf) -> tokio::task::JoinHandle<()> {
    let mut sessions = core
        .workspace
        .merged_sessions_watch(core.sessions.watch_sessions());
    let mut chats = core.workspace.watch_chats();
    let mut connectivity = core.doc_host.watch_connectivity();
    let mut updates = core.harness_updates.watch();
    let org_sync = core.org_sync.clone();
    let mut org_notifications = Some(org_sync.subscribe_notifications());
    let mut notifier = Notifier::new(
        data_dir,
        core.device_id.clone(),
        core.viewport_focus.clone(),
        Box::new(cielon_notify::post),
    );
    tokio::spawn(async move {
        const UPDATE_DEBOUNCE: Duration = Duration::from_secs(1);
        notifier.sessions(
            &sessions.borrow_and_update(),
            &chats.borrow_and_update(),
            chrono::Utc::now(),
        );
        notifier.connectivity(connectivity.borrow_and_update().state, Instant::now());
        let mut updates_due: Option<tokio::time::Instant> =
            Some(tokio::time::Instant::now() + UPDATE_DEBOUNCE);
        loop {
            let settles_at = notifier.next_settled();
            tokio::select! {
                changed = sessions.changed() => {
                    if changed.is_err() { break; }
                    let sessions = sessions.borrow_and_update().clone();
                    notifier.sessions(&sessions, &chats.borrow(), chrono::Utc::now());
                }
                changed = chats.changed() => {
                    if changed.is_err() { break; }
                    let chats = chats.borrow_and_update().clone();
                    notifier.sessions(&sessions.borrow(), &chats, chrono::Utc::now());
                }
                changed = connectivity.changed() => {
                    if changed.is_err() { break; }
                    let state = connectivity.borrow_and_update().state;
                    notifier.connectivity(state, Instant::now());
                }
                changed = updates.changed() => {
                    if changed.is_err() { break; }
                    updates.borrow_and_update();
                    updates_due.get_or_insert(tokio::time::Instant::now() + UPDATE_DEBOUNCE);
                }
                result = async {
                    match org_notifications.as_mut() {
                        Some(rx) => Some(rx.recv().await),
                        None => std::future::pending().await,
                    }
                } => {
                    match result {
                        Some(Ok(notif)) => {
                            notifier.org_notification(
                                &notif,
                                org_sync.current_user_id().as_deref(),
                                org_sync.active_org_id().as_deref(),
                            );
                        }
                        Some(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {}
                        Some(Err(tokio::sync::broadcast::error::RecvError::Closed)) | None => {
                            org_notifications = None;
                        }
                    }
                }
                _ = async {
                    match settles_at {
                        Some(at) => {
                            let wait = (at - chrono::Utc::now()).to_std().unwrap_or_default();
                            tokio::time::sleep(wait).await;
                        }
                        None => std::future::pending().await,
                    }
                } => {
                    notifier.flush(chrono::Utc::now());
                }
                _ = async {
                    match updates_due {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {
                    updates_due = None;
                    let statuses = updates.borrow().clone();
                    notifier.updates(&statuses);
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_plugin_s_banner_keeps_to_the_settings_and_its_pace() {
        assert_eq!(asked_outcome(true, false, true, true), "posted");
        assert_eq!(
            asked_outcome(true, true, true, true),
            "held",
            "only when in the background, and a window is in front"
        );
        assert_eq!(asked_outcome(true, true, false, true), "posted");
        assert_eq!(asked_outcome(false, false, false, true), "off");
        assert_eq!(
            asked_outcome(true, false, false, false),
            "unavailable",
            "a server never shows banners"
        );
        let mut history = std::collections::VecDeque::new();
        let t0 = Instant::now();
        assert!(asked_in_time(&mut history, t0));
        assert!(
            !asked_in_time(&mut history, t0 + Duration::from_secs(1)),
            "too soon after the last"
        );
        let mut at = t0;
        for _ in 1..ASKED_PER_MINUTE {
            at += ASKED_APART;
            assert!(asked_in_time(&mut history, at));
        }
        assert!(
            !asked_in_time(&mut history, at + ASKED_APART),
            "a minute's worth"
        );
        assert!(
            asked_in_time(&mut history, t0 + Duration::from_secs(61)),
            "a minute on, one more"
        );
    }

    use super::*;
    use std::sync::{Arc, Mutex};

    fn baseline(indicator: Indicator, turn: Option<&str>) -> SessionNotificationState {
        SessionNotificationState {
            indicator,
            last_completed_turn: turn.map(str::to_owned),
            fresh: true,
        }
    }

    #[test]
    fn interrupted_and_expired_activity_never_ping() {
        let working = baseline(Indicator::Working, Some("old"));
        let idle = baseline(Indicator::None, Some("old"));
        assert_eq!(idle.ping_since(&working, false), None);
        assert_eq!(
            baseline(Indicator::None, None).ping_since(&baseline(Indicator::Working, None), false),
            None
        );
    }

    #[test]
    fn a_run_error_pings_once_and_never_masquerades_as_completion() {
        let working = baseline(Indicator::Working, Some("old"));
        let errored = baseline(Indicator::Errored, Some("failed"));
        assert_eq!(errored.ping_since(&working, false), Some(Ping::Attention));
        assert_eq!(errored.ping_since(&errored, false), None);
    }

    #[test]
    fn durable_connectivity_degradation_pings_once_per_outage() {
        use cielon_proto::ConnectivityState as State;

        assert_eq!(
            connectivity_ping_since(State::Connected, State::Disabled),
            None
        );
        assert_eq!(
            connectivity_ping_since(State::Reconnecting, State::Connected),
            Some(Ping::Attention)
        );
        assert_eq!(
            connectivity_ping_since(State::Offline, State::Reconnecting),
            None
        );
        assert_eq!(
            connectivity_ping_since(State::Connected, State::Offline),
            None
        );
        assert_eq!(
            connectivity_ping_since(State::Offline, State::Connected),
            Some(Ping::Attention)
        );
    }

    #[test]
    fn ordinary_queue_completions_survive_coalesced_working_states() {
        let first = baseline(Indicator::Working, None);
        let second = baseline(Indicator::Working, Some("first"));
        assert_eq!(second.ping_since(&first, false), Some(Ping::Done));
        assert_eq!(second.ping_since(&second, false), None);
        let last = baseline(Indicator::None, Some("second"));
        assert_eq!(last.ping_since(&second, false), Some(Ping::Done));
        assert_eq!(last.ping_since(&last, false), None);
    }

    #[test]
    fn pending_send_consumes_completion_but_preserves_input_requests() {
        let before = baseline(Indicator::Working, None);
        let settled = baseline(Indicator::None, Some("first"));
        assert_eq!(settled.ping_since(&before, true), None);
        assert_eq!(settled.ping_since(&settled, false), None);
        let question = baseline(Indicator::AwaitingInput, Some("first"));
        assert_eq!(question.ping_since(&settled, true), Some(Ping::Request));
        assert_eq!(question.ping_since(&question, false), None);
    }

    #[test]
    fn stale_completion_is_consumed_without_replaying_on_a_heartbeat() {
        let before = baseline(Indicator::Working, None);
        let mut stale = baseline(Indicator::None, Some("old"));
        stale.fresh = false;
        assert_eq!(stale.ping_since(&before, false), None);
        let refreshed = baseline(Indicator::Working, Some("old"));
        assert_eq!(refreshed.ping_since(&stale, false), None);
    }

    #[test]
    fn connectivity_boot_outages_seed_silently_then_later_outages_alert() {
        use cielon_proto::ConnectivityState as State;
        let t0 = Instant::now();

        let mut warm = ConnectivityNotificationState::default();
        assert_eq!(warm.update(State::Disabled, false, t0), None);
        assert_eq!(warm.update(State::Offline, true, t0), None);
        assert_eq!(
            warm.update(State::Connected, true, t0 + Duration::from_secs(6)),
            None
        );
        assert_eq!(
            warm.update(State::Offline, true, t0 + Duration::from_secs(7)),
            Some(Ping::Attention)
        );

        let mut cold = ConnectivityNotificationState::default();
        assert_eq!(cold.update(State::Connected, true, t0), None);
        assert_eq!(
            cold.update(State::Offline, true, t0 + Duration::from_secs(4)),
            None
        );
        assert_eq!(
            cold.update(State::Connected, true, t0 + Duration::from_secs(5)),
            None
        );
        assert_eq!(
            cold.update(State::Reconnecting, true, t0 + Duration::from_secs(6)),
            Some(Ping::Attention)
        );

        let mut healthy = ConnectivityNotificationState::default();
        assert_eq!(healthy.update(State::Connected, true, t0), None);
        assert_eq!(
            healthy.update(State::Offline, true, t0 + Duration::from_secs(6)),
            Some(Ping::Attention)
        );

        assert_eq!(
            healthy.update(State::Disabled, false, t0 + Duration::from_secs(7)),
            None
        );
        assert_eq!(
            healthy.update(State::Offline, true, t0 + Duration::from_secs(7)),
            None
        );
    }

    #[test]
    fn focus_reports_expire_and_clear() {
        let focus = ViewportFocus::default();
        let now = Instant::now();
        assert!(!focus.any_at(now));
        focus.set_at("window", true, now);
        assert!(focus.any_at(now + Duration::from_secs(10)));
        assert!(!focus.any_at(now + ViewportFocus::TTL + Duration::from_secs(1)));
        focus.set_at("window", true, now);
        focus.set_at("window", false, now);
        assert!(!focus.any_at(now));
    }

    #[test]
    fn preferences_default_on_and_read_the_app_settings() {
        assert_eq!(
            Prefs::from_value(None),
            Prefs {
                enabled: true,
                background_only: true,
                agent_updates: true
            }
        );
        let value = serde_json::json!({
            "notificationsEnabled": false,
            "notificationsBackgroundOnly": false,
            "theme": "dark",
        });
        assert_eq!(
            Prefs::from_value(Some(&value)),
            Prefs {
                enabled: false,
                background_only: false,
                agent_updates: true
            }
        );
    }

    #[test]
    fn org_notifications_notify_once_and_ignore_self_authored() {
        let dir = tempfile::tempdir().unwrap();
        let (mut notifier, posted, focus) = notifier(dir.path());
        let mk_notif = |id: &str, kind: &str, actor: &str, chat_id: Option<&str>, payload| {
            cielon_proto::OrgNotification {
                id: id.into(),
                recipient_user_id: "user-me".into(),
                kind: kind.into(),
                chat_id: chat_id.map(str::to_string),
                actor_user_id: actor.into(),
                payload,
                created_at: 1000,
                read_at: None,
            }
        };

        // 1. Self-authored notifications are ignored even when actor != recipient or equal.
        let self_notif = mk_notif(
            "n-self",
            "mention",
            "user-me",
            Some("chat-1"),
            serde_json::json!({ "bodyPreview": "hello" }),
        );
        notifier.org_notification(&self_notif, Some("user-me"), Some("org-1"));
        assert!(posted.lock().unwrap().is_empty());

        // 2. share_invited fires a notification with org scope and deduplicates by id.
        let invite = mk_notif(
            "n-inv-1",
            "share_invited",
            "user-alice",
            Some("chat-shared"),
            serde_json::json!({ "title": "Auth refactor", "role": "driver" }),
        );
        notifier.org_notification(&invite, Some("user-me"), Some("org-1"));
        notifier.org_notification(&invite, Some("user-me"), Some("org-1"));
        {
            let items = posted.lock().unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].0, "Shared session invite");
            assert_eq!(items[0].1, "Auth refactor (driver)");
            let parsed = cielon_notify::parse_notification_target(items[0].2.as_deref().unwrap())
                .expect("parsed invite target");
            assert_eq!(parsed.chat_id, "chat-shared");
            assert_eq!(parsed.comment_id, None);
            assert_eq!(parsed.message_id, None);
            assert_eq!(parsed.org_id.as_deref(), Some("org-1"));
        }

        // 3. mention threads commentId, replyToMessageId, and active org into target.
        let mention = mk_notif(
            "n-men-1",
            "mention",
            "user-bob",
            Some("chat-shared"),
            serde_json::json!({
                "commentId": "c-1",
                "replyToMessageId": "m-42",
                "bodyPreview": "@me check this diff"
            }),
        );
        notifier.org_notification(&mention, Some("user-me"), Some("org-1"));
        {
            let items = posted.lock().unwrap();
            assert_eq!(items.len(), 2);
            assert_eq!(items[1].0, "Mentioned in session");
            assert_eq!(items[1].1, "@me check this diff");
            let parsed = cielon_notify::parse_notification_target(items[1].2.as_deref().unwrap())
                .expect("parsed mention target");
            assert_eq!(parsed.chat_id, "chat-shared");
            assert_eq!(parsed.comment_id.as_deref(), Some("c-1"));
            assert_eq!(parsed.message_id.as_deref(), Some("m-42"));
            assert_eq!(parsed.org_id.as_deref(), Some("org-1"));
        }

        // 4. Inline @person mention (commentId only, no replyToMessageId) and missing org fall back cleanly.
        let inline_mention = mk_notif(
            "n-men-2",
            "mention",
            "user-bob",
            Some("chat-shared"),
            serde_json::json!({ "commentId": "msg-inline-7", "bodyPreview": "@me look here" }),
        );
        notifier.org_notification(&inline_mention, Some("user-me"), None);
        {
            let items = posted.lock().unwrap();
            assert_eq!(items.len(), 3);
            let parsed = cielon_notify::parse_notification_target(items[2].2.as_deref().unwrap())
                .expect("parsed inline mention target");
            assert_eq!(parsed.chat_id, "chat-shared");
            assert_eq!(parsed.comment_id.as_deref(), Some("msg-inline-7"));
            assert_eq!(parsed.message_id, None);
            assert_eq!(parsed.org_id, None);
        }

        // 5. Already-read and background-focused notifications are suppressed (still deduped).
        let already_read = cielon_proto::OrgNotification {
            read_at: Some(2000),
            ..mk_notif("n-read", "mention", "user-bob", Some("c"), serde_json::json!({}))
        };
        notifier.org_notification(&already_read, Some("user-me"), Some("org-1"));
        focus.set("window", true);
        let while_focused = mk_notif(
            "n-focused",
            "share_invited",
            "user-bob",
            Some("chat-2"),
            serde_json::json!({ "title": "Quiet" }),
        );
        notifier.org_notification(&while_focused, Some("user-me"), Some("org-1"));
        focus.set("window", false);
        notifier.org_notification(&while_focused, Some("user-me"), Some("org-1"));
        assert_eq!(posted.lock().unwrap().len(), 3);
    }

    type Posted = Arc<Mutex<Vec<(String, String, Option<String>)>>>;

    fn notifier(dir: &Path) -> (Notifier, Posted, ViewportFocus) {
        let posted: Posted = Arc::default();
        let sink = posted.clone();
        let focus = ViewportFocus::default();
        let notifier = Notifier::new(
            dir.to_path_buf(),
            "mac".into(),
            focus.clone(),
            Box::new(move |title, body, target| {
                sink.lock()
                    .unwrap()
                    .push((title.into(), body.into(), target.map(str::to_owned)));
            }),
        );
        (notifier, posted, focus)
    }

    fn session(chat_id: &str, turn: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> Session {
        serde_json::from_value(serde_json::json!({
            "chatId": chat_id,
            "deviceId": "mac",
            "status": "idle",
            "updatedAt": now,
            "lastCompletedTurn": turn,
        }))
        .expect("session fixture")
    }

    fn chat(id: &str, title: &str, parent: Option<&str>) -> Chat {
        let mut chat: Chat = serde_json::from_value(serde_json::json!({
            "id": id,
            "title": title,
            "deviceId": "mac",
            "archived": false,
            "cwd": null,
            "branch": null,
            "checkoutId": null,
            "config": null,
            "lastMessagePreview": null,
            "lastMessageAt": null,
            "createdAt": chrono::Utc::now(),
        }))
        .expect("chat fixture");
        chat.parent_chat_id = parent.map(str::to_owned);
        chat
    }

    #[test]
    fn finished_runs_banner_top_level_chats_unless_focused_or_off() {
        let dir = tempfile::tempdir().unwrap();
        let (mut notifier, posted, focus) = notifier(dir.path());
        let now = chrono::Utc::now();
        let chats = [
            chat("a", "Fix the build", None),
            chat("side", "Side", Some("a")),
        ];
        notifier.sessions(
            &[
                session("a", Some("t1"), now),
                session("side", Some("s1"), now),
            ],
            &chats,
            now,
        );
        assert!(posted.lock().unwrap().is_empty());
        notifier.sessions(
            &[
                session("a", Some("t2"), now),
                session("side", Some("s2"), now),
            ],
            &chats,
            now,
        );
        notifier.flush(now + DONE_SETTLE);
        assert_eq!(
            *posted.lock().unwrap(),
            vec![(
                "Fix the build".into(),
                "Run finished".into(),
                Some("a".into())
            )]
        );
        focus.set("window", true);
        notifier.sessions(&[session("a", Some("t3"), now)], &chats, now);
        notifier.flush(now + DONE_SETTLE);
        assert_eq!(posted.lock().unwrap().len(), 1);
        focus.set("window", false);
        std::fs::write(
            dir.path().join("ui-settings.json"),
            r#"{"notificationsEnabled": false}"#,
        )
        .unwrap();
        notifier.sessions(&[session("a", Some("t4"), now)], &chats, now);
        notifier.flush(now + DONE_SETTLE);
        assert_eq!(posted.lock().unwrap().len(), 1);
    }

    fn working(chat_id: &str, turn: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> Session {
        let mut row = session(chat_id, turn, now);
        row.status = cielon_proto::SessionStatus::Working;
        row.started_at = Some(now);
        row
    }

    #[test]
    fn a_send_steer_or_queued_send_never_rings_finished() {
        let dir = tempfile::tempdir().unwrap();
        let (mut notifier, posted, _) = notifier(dir.path());
        let chats = [chat("a", "Fix the build", None)];
        let t0 = chrono::Utc::now();
        let at = |ms: i64| t0 + chrono::Duration::milliseconds(ms);
        notifier.sessions(&[session("a", Some("t1"), at(0))], &chats, at(0));

        notifier.sessions(&[working("a", Some("t1"), at(10))], &chats, at(10));
        notifier.flush(at(10_000));
        notifier.sessions(&[working("a", Some("t2"), at(20))], &chats, at(20));
        notifier.flush(at(10_000));
        notifier.sessions(&[session("a", Some("t3"), at(30))], &chats, at(30));
        notifier.sessions(&[working("a", Some("t3"), at(200))], &chats, at(200));
        notifier.flush(at(10_000));
        assert!(
            posted.lock().unwrap().is_empty(),
            "rang on a send: {:?}",
            posted.lock().unwrap()
        );

        notifier.sessions(&[session("a", Some("t4"), at(20_000))], &chats, at(20_000));
        notifier.flush(at(30_000));
        notifier.flush(at(40_000));
        assert_eq!(posted.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_question_or_failure_rings_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (mut notifier, posted, _) = notifier(dir.path());
        let chats = [chat("a", "Fix the build", None)];
        let now = chrono::Utc::now();
        notifier.sessions(&[working("a", Some("t1"), now)], &chats, now);
        let mut asking = working("a", Some("t1"), now);
        asking.status = cielon_proto::SessionStatus::AwaitingInput;
        notifier.sessions(&[asking], &chats, now);
        assert_eq!(posted.lock().unwrap().len(), 1);
        assert_eq!(posted.lock().unwrap()[0].1, "Waiting on your input");
    }

    #[test]
    fn agent_updates_banner_once_per_release() {
        let dir = tempfile::tempdir().unwrap();
        let (mut notifier, posted, _) = notifier(dir.path());
        let status = |phase: &str, version: Option<&str>| -> HarnessUpdateStatus {
            serde_json::from_value(serde_json::json!({
                "harness": "codex",
                "phase": phase,
                "latestVersion": version,
            }))
            .expect("update fixture")
        };
        notifier.updates(&[status("available", Some("1.2"))]);
        notifier.updates(&[status("available", Some("1.2"))]);
        assert_eq!(posted.lock().unwrap().len(), 1);
        assert_eq!(
            posted.lock().unwrap()[0].2.as_deref(),
            Some(cielon_notify::AGENT_UPDATES_TARGET)
        );
        notifier.updates(&[status("available", None)]);
        notifier.updates(&[status("current", None)]);
        notifier.updates(&[status("available", None)]);
        assert_eq!(posted.lock().unwrap().len(), 3);
    }

    #[test]
    fn org_review_request_and_pending_decision_notifications_encode_targets() {
        let dir = tempfile::tempdir().unwrap();
        let (mut notifier, posted, _) = notifier(dir.path());

        // Review request from teammate encodes chatId, commentId, messageId, and orgId.
        let review_notif = cielon_proto::OrgNotification {
            id: "n_rev_1".into(),
            recipient_user_id: "u_owner".into(),
            actor_user_id: "u_viewer".into(),
            kind: "review_request".into(),
            chat_id: Some("c_shared_1".into()),
            payload: serde_json::json!({
                "commentId": "cmt_9",
                "replyToMessageId": "m_4",
                "bodyPreview": "Please review this diff",
                "orgId": "org_1",
            }),
            created_at: 1000,
            read_at: None,
        };
        notifier.org_notification(&review_notif, Some("u_owner"), Some("org_1"));
        // Duplicate delivery is deduplicated.
        notifier.org_notification(&review_notif, Some("u_owner"), Some("org_1"));

        // Pending approval emitted by the owner's own host engine still notifies the owner.
        let approval_notif = cielon_proto::OrgNotification {
            id: "n_dec_1".into(),
            recipient_user_id: "u_owner".into(),
            actor_user_id: "u_owner".into(),
            kind: "pending_decision".into(),
            chat_id: Some("c_shared_1".into()),
            payload: serde_json::json!({
                "decisionId": "req_1",
                "decisionKind": "approval",
                "toolName": "Bash",
                "bodyPreview": "Run cargo test?",
                "orgId": "org_1",
            }),
            created_at: 2000,
            read_at: None,
        };
        notifier.org_notification(&approval_notif, Some("u_owner"), Some("org_1"));

        // Already-read notification is ignored.
        let read_notif = cielon_proto::OrgNotification {
            id: "n_rev_read".into(),
            read_at: Some(3000),
            ..review_notif.clone()
        };
        notifier.org_notification(&read_notif, Some("u_owner"), Some("org_1"));

        let items = posted.lock().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0, "Review requested");
        assert_eq!(items[0].1, "Please review this diff");
        let target0 = cielon_notify::parse_notification_target(items[0].2.as_deref().unwrap())
            .expect("decoded review target");
        assert_eq!(target0.chat_id, "c_shared_1");
        assert_eq!(target0.comment_id.as_deref(), Some("cmt_9"));
        assert_eq!(target0.message_id.as_deref(), Some("m_4"));
        assert_eq!(target0.org_id.as_deref(), Some("org_1"));

        assert_eq!(items[1].0, "Approval needed");
        assert_eq!(items[1].1, "Run cargo test?");
        let target1 = cielon_notify::parse_notification_target(items[1].2.as_deref().unwrap())
            .expect("decoded decision target");
        assert_eq!(target1.chat_id, "c_shared_1");
        assert_eq!(target1.comment_id, None);
        assert_eq!(target1.org_id.as_deref(), Some("org_1"));
    }

    #[test]
    fn streamer_mode_suppresses_desktop_notifications_without_overwriting_prefs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("ui-settings.json"),
            r#"{"notificationsEnabled": true, "agentUpdateNotifications": true, "streamerMode": true}"#,
        )
        .unwrap();
        let prefs = Prefs::read(dir.path());
        assert!(!prefs.enabled);
        assert!(!prefs.agent_updates);

        let posted = Arc::new(Mutex::new(Vec::<(String, String, Option<String>)>::new()));
        let sink = posted.clone();
        let mut notifier = Notifier::new(
            dir.path().to_path_buf(),
            "dev_1".into(),
            ViewportFocus::default(),
            Box::new(move |title, body, target| {
                sink.lock().unwrap().push((
                    title.to_owned(),
                    body.to_owned(),
                    target.map(str::to_owned),
                ));
            }),
        );
        let review_notif = cielon_proto::OrgNotification {
            id: "n_stream_1".into(),
            recipient_user_id: "u_owner".into(),
            actor_user_id: "u_viewer".into(),
            kind: "review_request".into(),
            chat_id: Some("c_hidden".into()),
            payload: serde_json::json!({ "bodyPreview": "Secret review" }),
            created_at: 1000,
            read_at: None,
        };
        notifier.org_notification(&review_notif, Some("u_owner"), Some("org_1"));
        assert!(posted.lock().unwrap().is_empty());

        std::fs::write(
            dir.path().join("ui-settings.json"),
            r#"{"notificationsEnabled": true, "agentUpdateNotifications": true, "streamerMode": false}"#,
        )
        .unwrap();
        let restored = Prefs::read(dir.path());
        assert!(restored.enabled);
        assert!(restored.agent_updates);
    }
}
