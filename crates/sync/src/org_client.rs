use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::future::BoxFuture;
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use cielon_proto::{
    ChatVisitCursor, NotificationsSyncEvent, OrgCatalogItem, OrgCatalogKind, OrgFeatures,
    OrgNotification, OrgPolicies, OrgSigningKey, ShareSummary, SubscriptionState,
};

use crate::env::SyncEnv;
use crate::socket::CloseInfo;
use crate::types::{StaticUrl, SyncError, UrlProvider};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const BACKOFF_BASE: Duration = Duration::from_millis(250);
const BACKOFF_CAP: Duration = Duration::from_secs(16);
const STABLE_RESET: Duration = Duration::from_secs(30);
const OFFLINE_PARK_RECHECK: Duration = Duration::from_secs(30);

pub type OrgTokenRefresher =
    Arc<dyn Fn() -> BoxFuture<'static, Result<(), SyncError>> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub enum OrgRoomEvent {
    Connected,
    Disconnected,
    AuthRejected,
    StateChanged {
        state: SubscriptionState,
        error: Option<String>,
    },
    Hello {
        org_id: String,
        policies: OrgPolicies,
        features: OrgFeatures,
        shares: Vec<ShareSummary>,
        revocation_epoch: u64,
        unread_notifications: Vec<OrgNotification>,
        unread_count: u64,
        visits: Vec<ChatVisitCursor>,
        signing_keys: Vec<OrgSigningKey>,
        catalog_items: Vec<OrgCatalogItem>,
    },
    PolicyUpdate(OrgPolicies),
    ShareUpsert(ShareSummary),
    ShareRemove {
        chat_id: String,
        reason: Option<String>,
        child_chat_ids: Vec<String>,
    },
    Notification(OrgNotification),
    NotificationsSync(NotificationsSyncEvent),
    VisitUpdate(ChatVisitCursor),
    MemberRevoked {
        user_id: String,
        epoch: u64,
    },
    SigningKeyUpdated(OrgSigningKey),
    CatalogUpdated {
        action: String,
        item: Option<OrgCatalogItem>,
        kind: Option<String>,
        id: Option<String>,
        version: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OrgServerMsg {
    Hello {
        #[serde(default, rename = "orgId")]
        org_id: String,
        #[serde(default)]
        policies: OrgPolicies,
        #[serde(default)]
        features: Option<OrgFeatures>,
        #[serde(default)]
        shares: Vec<ShareSummary>,
        #[serde(default, rename = "revocationEpoch")]
        revocation_epoch: u64,
        #[serde(default, rename = "unreadNotifications")]
        unread_notifications: Vec<OrgNotification>,
        #[serde(default, rename = "unreadCount")]
        unread_count: Option<u64>,
        #[serde(default)]
        visits: Vec<ChatVisitCursor>,
        #[serde(default, rename = "signingKeys")]
        signing_keys: Vec<OrgSigningKey>,
        #[serde(default, rename = "catalogItems")]
        catalog_items: Vec<OrgCatalogItem>,
    },
    PolicyUpdate {
        policies: OrgPolicies,
    },
    ShareUpsert {
        share: ShareSummary,
    },
    ShareRemove {
        #[serde(rename = "chatId")]
        chat_id: String,
        #[serde(default, rename = "aclVersion")]
        acl_version: Option<u64>,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default, rename = "childChatIds")]
        child_chat_ids: Vec<String>,
    },
    ShareRemoved {
        #[serde(rename = "chatId")]
        chat_id: String,
        #[serde(default, rename = "aclVersion")]
        acl_version: Option<u64>,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default, rename = "childChatIds")]
        child_chat_ids: Vec<String>,
    },
    Notification {
        notification: OrgNotification,
        #[serde(default, rename = "unreadCount")]
        unread_count: Option<u64>,
    },
    NotificationsSync(NotificationsSyncEvent),
    VisitUpdate {
        visit: ChatVisitCursor,
    },
    MemberRevoked {
        #[serde(rename = "userId")]
        user_id: String,
        #[serde(default)]
        epoch: u64,
    },
    OrgSigningKeyUpdated {
        key: OrgSigningKey,
    },
    OrgCatalogUpdated {
        #[serde(default)]
        action: String,
        #[serde(default)]
        item: Option<OrgCatalogItem>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        version: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Default)]
struct Shared {
    org_id: String,
    shares: HashMap<String, ShareSummary>,
    share_versions: HashMap<String, (u64, bool)>,
    removed_share_versions: HashMap<String, u64>,
    policies: OrgPolicies,
    features: OrgFeatures,
    revocation_epoch: u64,
    signing_keys: HashMap<String, OrgSigningKey>,
    catalog_items: HashMap<(OrgCatalogKind, String, String), OrgCatalogItem>,
    connected: bool,
    revoked: bool,
    state: SubscriptionState,
    last_error: Option<String>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct OrgPipe {
    pub tx: mpsc::Sender<String>,
    pub rx: mpsc::Receiver<String>,
    pub close_rx: Option<oneshot::Receiver<CloseInfo>>,
}

impl OrgPipe {
    fn take_session_end(&mut self) -> SessionEnd {
        if let Some(mut rx) = self.close_rx.take()
            && let Ok(info) = rx.try_recv()
        {
            if info.code == 4401 || info.reason.eq_ignore_ascii_case("unauthorized") {
                return SessionEnd::RefreshAuth;
            }
            if info.code == 4403
                || info.reason == "membership_revoked"
                || info.reason == "org_deleted"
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
        SessionEnd::Reconnect("disconnected".into())
    }
}

pub trait OrgConnector: Send + Sync + 'static {
    fn connect(&self) -> BoxFuture<'static, Result<OrgPipe, SyncError>>;
}

struct WsOrgConnector {
    provider: Arc<dyn UrlProvider>,
    env: SyncEnv,
}

fn spawn_ws_pipe<S>(ws: crate::socket::Connection<S>, env: SyncEnv) -> OrgPipe
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, out_rx) = mpsc::channel::<String>(32);
    let (in_tx, in_rx) = mpsc::channel::<String>(64);
    let (close_tx, close_rx) = oneshot::channel();
    tokio::spawn(async move {
        crate::socket::pump_with_close_env(
            ws,
            out_rx,
            in_tx,
            WsMessage::Text,
            |frame| match frame {
                WsMessage::Text(text) if text != "pong" => Some(text),
                _ => None,
            },
            close_tx,
            env,
        )
        .await;
    });
    OrgPipe {
        tx: out_tx,
        rx: in_rx,
        close_rx: Some(close_rx),
    }
}

impl OrgConnector for WsOrgConnector {
    fn connect(&self) -> BoxFuture<'static, Result<OrgPipe, SyncError>> {
        let provider = self.provider.clone();
        let env = self.env.clone();
        Box::pin(async move {
            let ws = match dial_org(&provider).await {
                DialOutcome::Connected(ws) => ws,
                DialOutcome::Unauthorized(err) => return Err(err),
                DialOutcome::Forbidden(err) => return Err(SyncError::JoinRefused(err.to_string())),
                DialOutcome::Retryable(err) => return Err(err),
            };
            Ok(spawn_ws_pipe(ws, env))
        })
    }
}

enum DialOutcome {
    Connected(crate::dial::WsStream),
    Unauthorized(SyncError),
    Forbidden(SyncError),
    Retryable(SyncError),
}

enum SessionEnd {
    Reconnect(String),
    RefreshAuth,
    Forbidden(String),
    Stop,
}

enum Waited {
    Elapsed,
    Woke,
    Shutdown,
}

pub struct OrgClient {
    shared: Arc<Mutex<Shared>>,
    events: broadcast::Sender<OrgRoomEvent>,
    shutdown: watch::Sender<bool>,
    redial: mpsc::Sender<()>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl OrgClient {
    /// Spawns a background `/org/{orgId}/ws` client that connects and reconnects
    /// with exponential backoff without blocking startup.
    pub fn spawn(
        provider: Arc<dyn UrlProvider>,
        token_changes: Option<watch::Receiver<u64>>,
        refresher: Option<OrgTokenRefresher>,
    ) -> Self {
        Self::spawn_with_env(provider, token_changes, refresher, SyncEnv::production())
    }

    pub fn spawn_with_env(
        provider: Arc<dyn UrlProvider>,
        token_changes: Option<watch::Receiver<u64>>,
        refresher: Option<OrgTokenRefresher>,
        env: SyncEnv,
    ) -> Self {
        let connector = Arc::new(WsOrgConnector {
            provider,
            env: env.clone(),
        });
        Self::spawn_with_connector_and_env(connector, token_changes, refresher, env)
    }

    pub fn spawn_with_connector(
        connector: Arc<dyn OrgConnector>,
        token_changes: Option<watch::Receiver<u64>>,
        refresher: Option<OrgTokenRefresher>,
    ) -> Self {
        Self::spawn_with_connector_and_env(
            connector,
            token_changes,
            refresher,
            SyncEnv::production(),
        )
    }

    pub fn spawn_with_connector_and_env(
        connector: Arc<dyn OrgConnector>,
        token_changes: Option<watch::Receiver<u64>>,
        refresher: Option<OrgTokenRefresher>,
        env: SyncEnv,
    ) -> Self {
        Self::spawn_internal(connector, token_changes, refresher, None, env)
    }

    pub async fn connect(url: &str) -> Result<Self, SyncError> {
        Self::connect_via(Arc::new(StaticUrl(url.to_string()))).await
    }

    pub async fn connect_via(provider: Arc<dyn UrlProvider>) -> Result<Self, SyncError> {
        Self::connect_via_with_refresh(provider, None, None).await
    }

    pub async fn connect_via_with_refresh(
        provider: Arc<dyn UrlProvider>,
        token_changes: Option<watch::Receiver<u64>>,
        refresher: Option<OrgTokenRefresher>,
    ) -> Result<Self, SyncError> {
        let env = SyncEnv::production();
        let connector = Arc::new(WsOrgConnector {
            provider,
            env: env.clone(),
        });
        let (ready_tx, ready_rx) = oneshot::channel();
        let client = Self::spawn_internal(connector, token_changes, refresher, Some(ready_tx), env);
        match ready_rx.await {
            Ok(Ok(())) => Ok(client),
            Ok(Err(err)) => {
                client.shutdown().await;
                Err(err)
            }
            Err(_) => Err(SyncError::Closed),
        }
    }

    fn spawn_internal(
        connector: Arc<dyn OrgConnector>,
        token_changes: Option<watch::Receiver<u64>>,
        refresher: Option<OrgTokenRefresher>,
        ready: Option<oneshot::Sender<Result<(), SyncError>>>,
        env: SyncEnv,
    ) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (events, _) = broadcast::channel(256);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (redial_tx, redial_rx) = mpsc::channel(4);

        let actor = Actor {
            connector,
            shared: shared.clone(),
            events: events.clone(),
            shutdown: shutdown_rx,
            redial_rx,
            token_changes,
            refresher,
            env,
        };
        let task = tokio::spawn(actor.run(ready));

        Self {
            shared,
            events,
            shutdown: shutdown_tx,
            redial: redial_tx,
            task: Some(task),
        }
    }

    pub fn events(&self) -> broadcast::Receiver<OrgRoomEvent> {
        self.events.subscribe()
    }

    pub fn connected(&self) -> bool {
        lock(&self.shared).connected
    }

    pub fn org_id(&self) -> String {
        lock(&self.shared).org_id.clone()
    }

    pub fn shares(&self) -> Vec<ShareSummary> {
        let mut out: Vec<_> = lock(&self.shared).shares.values().cloned().collect();
        out.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.chat_id.cmp(&b.chat_id))
        });
        out
    }

    pub fn share(&self, chat_id: &str) -> Option<ShareSummary> {
        lock(&self.shared).shares.get(chat_id).cloned()
    }

    pub fn policies(&self) -> OrgPolicies {
        lock(&self.shared).policies.clone()
    }

    pub fn features(&self) -> OrgFeatures {
        lock(&self.shared).features.clone()
    }

    pub fn removed_share_version(&self, chat_id: &str) -> Option<u64> {
        lock(&self.shared).removed_share_versions.get(chat_id).copied()
    }

    pub fn revocation_epoch(&self) -> u64 {
        lock(&self.shared).revocation_epoch
    }

    pub fn revoked(&self) -> bool {
        lock(&self.shared).revoked
    }

    pub fn state(&self) -> (SubscriptionState, Option<String>) {
        let shared = lock(&self.shared);
        (shared.state, shared.last_error.clone())
    }

    pub fn signing_keys(&self) -> Vec<OrgSigningKey> {
        let mut out: Vec<_> = lock(&self.shared).signing_keys.values().cloned().collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.key.cmp(&b.key)));
        out
    }

    pub fn catalog_items(&self) -> Vec<OrgCatalogItem> {
        let mut out: Vec<_> = lock(&self.shared).catalog_items.values().cloned().collect();
        out.sort_by(|a, b| {
            (a.kind, &a.id, &a.version).cmp(&(b.kind, &b.id, &b.version))
        });
        out
    }

    pub fn redial(&self) {
        let _ = self.redial.try_send(());
    }

    pub async fn shutdown(mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for OrgClient {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct Actor {
    connector: Arc<dyn OrgConnector>,
    shared: Arc<Mutex<Shared>>,
    events: broadcast::Sender<OrgRoomEvent>,
    shutdown: watch::Receiver<bool>,
    redial_rx: mpsc::Receiver<()>,
    token_changes: Option<watch::Receiver<u64>>,
    refresher: Option<OrgTokenRefresher>,
    env: SyncEnv,
}

impl Actor {
    fn set_state(&self, state: SubscriptionState, error: Option<String>) {
        let changed = {
            let mut shared = lock(&self.shared);
            if shared.state == state && shared.last_error == error {
                false
            } else {
                shared.state = state;
                shared.last_error = error.clone();
                true
            }
        };
        if changed {
            let _ = self
                .events
                .send(OrgRoomEvent::StateChanged { state, error });
        }
    }

    async fn run(mut self, mut ready: Option<oneshot::Sender<Result<(), SyncError>>>) {
        let mut wake = self.env.signals.subscribe_wake();
        let mut online = self.env.signals.subscribe_online();
        let mut backoff = BACKOFF_BASE;
        let mut refreshed_for_401 = false;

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
            while self.redial_rx.try_recv().is_ok() {}

            let mut shutdown_dial = self.shutdown.clone();
            let dial = tokio::select! {
                biased;
                _ = shutdown_dial.wait_for(|stop| *stop) => return,
                res = tokio::time::timeout(CONNECT_TIMEOUT, self.connector.connect()) => match res {
                    Ok(Ok(pipe)) => Ok(pipe),
                    Ok(Err(err)) => Err(err),
                    Err(_) => Err(SyncError::WebSocket("org room connect timeout".into())),
                },
            };

            let pipe = match dial {
                Ok(pipe) => {
                    refreshed_for_401 = false;
                    pipe
                }
                Err(err @ SyncError::Auth(_)) => {
                    if !refreshed_for_401 && let Some(refresher) = &self.refresher {
                        refreshed_for_401 = true;
                        match refresher().await {
                            Ok(()) => {
                                backoff = BACKOFF_BASE;
                                continue;
                            }
                            Err(refresh_err) => {
                                tracing::warn!(error = %refresh_err, "org room token refresh failed after 401");
                            }
                        }
                    }
                    self.set_state(SubscriptionState::Failed, Some(err.to_string()));
                    let _ = self.events.send(OrgRoomEvent::AuthRejected);
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(err));
                        return;
                    }
                    match self.wait_backoff(&mut wake, &mut online, backoff).await {
                        Waited::Shutdown => return,
                        Waited::Woke => {
                            refreshed_for_401 = false;
                            backoff = BACKOFF_BASE;
                        }
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                    continue;
                }
                Err(SyncError::JoinRefused(detail)) => {
                    let err = SyncError::Auth(detail);
                    lock(&self.shared).revoked = true;
                    self.set_state(SubscriptionState::Failed, Some(err.to_string()));
                    let _ = self.events.send(OrgRoomEvent::AuthRejected);
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(err));
                        return;
                    }
                    // Wait for token change/wake or backoff instead of spinning on 403.
                    match self.wait_backoff(&mut wake, &mut online, BACKOFF_CAP).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => {}
                    }
                    continue;
                }
                Err(err) => {
                    tracing::debug!(error = %err, backoff_ms = backoff.as_millis() as u64, "org room dial failed; retrying");
                    self.set_state(SubscriptionState::Disconnected, Some(err.to_string()));
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(err));
                        return;
                    }
                    match self.wait_backoff(&mut wake, &mut online, backoff).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                    continue;
                }
            };

            let session_started = self.env.now();
            let end = self.run_session(pipe, &mut ready).await;
            let was_connected = {
                let mut shared = lock(&self.shared);
                std::mem::replace(&mut shared.connected, false)
            };

            match end {
                SessionEnd::Stop => return,
                SessionEnd::Forbidden(reason) => {
                    lock(&self.shared).revoked = true;
                    let msg = if reason.is_empty() {
                        "org room forbidden".to_string()
                    } else {
                        reason
                    };
                    self.set_state(SubscriptionState::Failed, Some(msg.clone()));
                    let _ = self.events.send(OrgRoomEvent::AuthRejected);
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(SyncError::Auth(msg)));
                        return;
                    }
                    match self.wait_backoff(&mut wake, &mut online, BACKOFF_CAP).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => {}
                    }
                }
                SessionEnd::RefreshAuth => {
                    if let Some(refresher) = &self.refresher {
                        match refresher().await {
                            Ok(()) => {
                                if was_connected {
                                    let _ = self.events.send(OrgRoomEvent::Disconnected);
                                }
                                self.set_state(
                                    SubscriptionState::Disconnected,
                                    Some("reconnecting after auth refresh".into()),
                                );
                                backoff = BACKOFF_BASE;
                                continue;
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "org room token refresh failed after close");
                                self.set_state(SubscriptionState::Failed, Some(err.to_string()));
                            }
                        }
                    } else {
                        self.set_state(
                            SubscriptionState::Failed,
                            Some("org room unauthorized".into()),
                        );
                    }
                    let _ = self.events.send(OrgRoomEvent::AuthRejected);
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(SyncError::Auth("org room unauthorized".into())));
                        return;
                    }
                    match self.wait_backoff(&mut wake, &mut online, backoff).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                }
                SessionEnd::Reconnect(reason) => {
                    if was_connected {
                        let _ = self.events.send(OrgRoomEvent::Disconnected);
                    }
                    self.set_state(SubscriptionState::Disconnected, Some(reason.clone()));
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(SyncError::WebSocket(reason)));
                        return;
                    }
                    if was_connected
                        && self.env.now().saturating_duration_since(session_started) >= STABLE_RESET
                    {
                        backoff = BACKOFF_BASE;
                    }
                    match self.wait_backoff(&mut wake, &mut online, backoff).await {
                        Waited::Shutdown => return,
                        Waited::Woke => backoff = BACKOFF_BASE,
                        Waited::Elapsed => backoff = (backoff * 2).min(BACKOFF_CAP),
                    }
                }
            }
        }
    }

    async fn run_session(
        &mut self,
        mut pipe: OrgPipe,
        ready: &mut Option<oneshot::Sender<Result<(), SyncError>>>,
    ) -> SessionEnd {
        let signals = self.env.signals.clone();
        loop {
            let next_msg = tokio::select! {
                biased;
                _ = self.shutdown.wait_for(|stop| *stop) => {
                    drop(pipe);
                    return SessionEnd::Stop;
                }
                _ = signals.until_resting() => {
                    drop(pipe);
                    return SessionEnd::Reconnect("resting".into());
                }
                _ = self.redial_rx.recv() => {
                    drop(pipe);
                    return SessionEnd::Reconnect("redial requested".into());
                }
                _ = wait_token_change(&mut self.token_changes) => {
                    drop(pipe);
                    return SessionEnd::Reconnect("token changed".into());
                }
                msg = pipe.rx.recv() => msg,
            };

            match next_msg {
                Some(text) => {
                    if text == "pong" {
                        continue;
                    }
                    self.handle_text(&text, ready);
                }
                None => {
                    return pipe.take_session_end();
                }
            }
        }
    }

    fn handle_text(&self, text: &str, ready: &mut Option<oneshot::Sender<Result<(), SyncError>>>) {
        let msg = match serde_json::from_str::<OrgServerMsg>(text) {
            Ok(msg) => msg,
            Err(err) => {
                tracing::debug!(error = %err, "org room: ignoring unrecognized message");
                return;
            }
        };
        match msg {
            OrgServerMsg::Hello {
                org_id,
                policies,
                features,
                shares,
                revocation_epoch,
                unread_notifications,
                unread_count,
                visits,
                signing_keys,
                catalog_items,
            } => {
                let features = features.unwrap_or_default();
                let unread_count = unread_count.unwrap_or(unread_notifications.len() as u64);
                let state_changed = {
                    let mut shared = lock(&self.shared);
                    shared.org_id = org_id.clone();
                    shared.policies = policies.clone();
                    shared.features = features.clone();
                    shared.revocation_epoch = revocation_epoch;
                    shared.revoked = false;
                    shared.shares.clear();
                    shared.share_versions.clear();
                    shared.removed_share_versions.clear();
                    for share in &shares {
                        shared
                            .share_versions
                            .insert(share.chat_id.clone(), (share.acl_version, false));
                        shared.shares.insert(share.chat_id.clone(), share.clone());
                    }
                    shared.signing_keys.clear();
                    for key in &signing_keys {
                        shared.signing_keys.insert(key.key.clone(), key.clone());
                    }
                    shared.catalog_items.clear();
                    for item in &catalog_items {
                        shared.catalog_items.insert(
                            (item.kind, item.id.clone(), item.version.clone()),
                            item.clone(),
                        );
                    }
                    shared.connected = true;
                    let changed = shared.state != SubscriptionState::Ready
                        || shared.last_error.is_some();
                    shared.state = SubscriptionState::Ready;
                    shared.last_error = None;
                    changed
                };
                let _ = self.events.send(OrgRoomEvent::Hello {
                    org_id,
                    policies,
                    features,
                    shares,
                    revocation_epoch,
                    unread_notifications,
                    unread_count,
                    visits,
                    signing_keys,
                    catalog_items,
                });
                let _ = self.events.send(OrgRoomEvent::Connected);
                if state_changed {
                    let _ = self.events.send(OrgRoomEvent::StateChanged {
                        state: SubscriptionState::Ready,
                        error: None,
                    });
                }
                if let Some(ready) = ready.take() {
                    let _ = ready.send(Ok(()));
                }
            }
            OrgServerMsg::PolicyUpdate { policies } => {
                lock(&self.shared).policies = policies.clone();
                let _ = self.events.send(OrgRoomEvent::PolicyUpdate(policies));
            }
            OrgServerMsg::ShareUpsert { share } => {
                let accepted = {
                    let mut shared = lock(&self.shared);
                    let stale = shared
                        .share_versions
                        .get(&share.chat_id)
                        .is_some_and(|&(max_v, removed)| {
                            share.acl_version < max_v || (removed && share.acl_version <= max_v)
                        });
                    if stale {
                        false
                    } else {
                        shared
                            .share_versions
                            .insert(share.chat_id.clone(), (share.acl_version, false));
                        shared.shares.insert(share.chat_id.clone(), share.clone());
                        true
                    }
                };
                if accepted {
                    let _ = self.events.send(OrgRoomEvent::ShareUpsert(share));
                }
            }
            OrgServerMsg::ShareRemove {
                chat_id,
                acl_version,
                reason,
                child_chat_ids,
            }
            | OrgServerMsg::ShareRemoved {
                chat_id,
                acl_version,
                reason,
                child_chat_ids,
            } => {
                let accepted = {
                    let mut shared = lock(&self.shared);
                    let existing_v = shared
                        .share_versions
                        .get(&chat_id)
                        .map(|(v, _)| *v)
                        .or_else(|| shared.shares.get(&chat_id).map(|s| s.acl_version));
                    match acl_version {
                        Some(v) if existing_v.is_some_and(|cur| v < cur) => false,
                        Some(v) => {
                            shared.share_versions.insert(chat_id.clone(), (v, true));
                            shared
                                .removed_share_versions
                                .entry(chat_id.clone())
                                .and_modify(|cur| *cur = (*cur).max(v))
                                .or_insert(v);
                            shared.shares.remove(&chat_id);
                            for child_id in &child_chat_ids {
                                shared.shares.remove(child_id);
                            }
                            true
                        }
                        None => {
                            let v = existing_v.unwrap_or(0);
                            shared.share_versions.insert(chat_id.clone(), (v, true));
                            shared.shares.remove(&chat_id);
                            for child_id in &child_chat_ids {
                                shared.shares.remove(child_id);
                            }
                            true
                        }
                    }
                };
                if accepted {
                    let _ = self.events.send(OrgRoomEvent::ShareRemove {
                        chat_id,
                        reason,
                        child_chat_ids,
                    });
                }
            }
            OrgServerMsg::Notification {
                notification,
                unread_count,
            } => {
                let _ = self.events.send(OrgRoomEvent::Notification(notification));
                if let Some(unread_count) = unread_count {
                    let _ = self
                        .events
                        .send(OrgRoomEvent::NotificationsSync(NotificationsSyncEvent {
                            unread_count,
                            ..NotificationsSyncEvent::default()
                        }));
                }
            }
            OrgServerMsg::NotificationsSync(sync) => {
                let _ = self.events.send(OrgRoomEvent::NotificationsSync(sync));
            }
            OrgServerMsg::VisitUpdate { visit } => {
                let _ = self.events.send(OrgRoomEvent::VisitUpdate(visit));
            }
            OrgServerMsg::MemberRevoked { user_id, epoch } => {
                {
                    let mut shared = lock(&self.shared);
                    shared.revocation_epoch = shared.revocation_epoch.max(epoch);
                }
                let _ = self
                    .events
                    .send(OrgRoomEvent::MemberRevoked { user_id, epoch });
            }
            OrgServerMsg::OrgSigningKeyUpdated { key } => {
                {
                    let mut shared = lock(&self.shared);
                    shared.signing_keys.insert(key.key.clone(), key.clone());
                    let revoked = key.revoked_at.is_some();
                    for item in shared.catalog_items.values_mut() {
                        if item.signing_key == key.key {
                            item.signer_revoked = revoked;
                            item.org_verified = !revoked;
                            item.signer_label = key.label.clone();
                            item.signer_fingerprint = key.fingerprint.clone();
                        }
                    }
                }
                let _ = self.events.send(OrgRoomEvent::SigningKeyUpdated(key));
            }
            OrgServerMsg::OrgCatalogUpdated {
                action,
                item,
                kind,
                id,
                version,
            } => {
                {
                    let mut shared = lock(&self.shared);
                    if action == "delete" || item.is_none() {
                        if let (Some(kind_s), Some(id_s)) = (kind.as_deref(), id.as_deref()) {
                            shared.catalog_items.retain(|(k, i, v), _| {
                                !(k.as_str() == kind_s
                                    && i == id_s
                                    && version.as_deref().is_none_or(|ver| ver == v))
                            });
                        }
                    } else if let Some(ref updated) = item {
                        shared.catalog_items.insert(
                            (updated.kind, updated.id.clone(), updated.version.clone()),
                            updated.clone(),
                        );
                    }
                }
                let _ = self.events.send(OrgRoomEvent::CatalogUpdated {
                    action,
                    item,
                    kind,
                    id,
                    version,
                });
            }
            OrgServerMsg::Unknown => {}
        }
    }

    async fn wait_backoff(
        &mut self,
        wake: &mut broadcast::Receiver<()>,
        online: &mut broadcast::Receiver<()>,
        wait: Duration,
    ) -> Waited {
        while wake.try_recv().is_ok() {}
        while online.try_recv().is_ok() {}
        let wait = if self.env.signals.path_is_offline() {
            wait.max(OFFLINE_PARK_RECHECK)
        } else {
            wait
        };
        tokio::select! {
            biased;
            _ = self.shutdown.wait_for(|stop| *stop) => Waited::Shutdown,
            _ = tokio::time::sleep(wait) => Waited::Elapsed,
            _ = wake.recv() => Waited::Woke,
            _ = online.recv() => Waited::Woke,
            _ = self.redial_rx.recv() => Waited::Woke,
            _ = wait_token_change(&mut self.token_changes) => Waited::Woke,
        }
    }
}

async fn dial_org(provider: &Arc<dyn UrlProvider>) -> DialOutcome {
    let url = match provider.url().await {
        Ok(url) => url,
        Err(SyncError::Auth(msg)) => return DialOutcome::Unauthorized(SyncError::Auth(msg)),
        Err(err) => return DialOutcome::Retryable(err),
    };
    match crate::dial::connect_ws(&url).await {
        Ok(ws) => DialOutcome::Connected(ws),
        Err(WsError::Http(resp)) => {
            let status = resp.status().as_u16();
            if status == 401 {
                DialOutcome::Unauthorized(SyncError::Auth("org room http 401".into()))
            } else if status == 403 {
                DialOutcome::Forbidden(SyncError::Auth("org room http 403".into()))
            } else {
                DialOutcome::Retryable(SyncError::WebSocket(format!("org room http {status}")))
            }
        }
        Err(err) => DialOutcome::Retryable(SyncError::WebSocket(err.to_string())),
    }
}

async fn wait_token_change(rx: &mut Option<watch::Receiver<u64>>) {
    match rx {
        Some(rx) => {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending::<()>().await,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    use tokio_tungstenite::tungstenite::http::StatusCode;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use cielon_proto::{OrgShareRole, SessionHostKind, ShareRole};

    use super::*;

    fn sample_share(chat_id: &str, updated_at: i64, role: ShareRole) -> ShareSummary {
        ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "owner-1".into(),
            host_device_id: "dev-host".into(),
            host_kind: SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: format!("Session {chat_id}"),
            org_role: OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at,
            role,
            members: Vec::new(),
            supports_control_grants: false,
            owner_driven_reason: None,
        }
    }

    #[tokio::test]
    async fn org_client_handles_hello_shares_policies_notifications_and_revocations() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let initial_share = sample_share("chat-1", 100, ShareRole::Viewer);
            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "policies": {
                        "allowWholeOrgShare": false,
                        "allowLocalHostDrivers": true,
                        "allowLocalVaultLeases": false,
                        "defaultLocalApprovalOwnerOnly": true,
                        "orgCloudEnabled": true,
                        "orgCloudMemberMonthlyCreditCap": 500
                    },
                    "shares": [initial_share],
                    "revocationEpoch": 2
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            let mut updated_share = sample_share("chat-1", 200, ShareRole::Driver);
            updated_share.acl_version = 2;
            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "share_upsert",
                    "share": updated_share
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            let share2 = sample_share("chat-2", 300, ShareRole::Owner);
            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "share_upsert",
                    "share": share2
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "policy_update",
                    "policies": {
                        "allowWholeOrgShare": true,
                        "allowLocalHostDrivers": false,
                        "allowLocalVaultLeases": true,
                        "defaultLocalApprovalOwnerOnly": false,
                        "orgCloudEnabled": true
                    }
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "notification",
                    "notification": {
                        "id": "n1",
                        "recipientUserId": "u1",
                        "kind": "comment_mention",
                        "chatId": "chat-1",
                        "actorUserId": "u2",
                        "payload": { "commentId": "c1" },
                        "createdAt": 400
                    }
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "share_remove",
                    "chatId": "chat-2"
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "member_revoked",
                    "userId": "u3",
                    "epoch": 5
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            let _ = ws.next().await;
        });

        let client = OrgClient::connect(&format!("ws://{addr}/org/org-1/ws?device=d1"))
            .await
            .unwrap();
        let mut events = client.events();

        // Wait until the last server message (member_revoked) has been processed.
        tokio::time::timeout(Duration::from_secs(2), async {
            while client.revocation_epoch() < 5 {
                let _ = events.recv().await;
            }
        })
        .await
        .expect("org client processed member_revoked");

        assert!(client.connected());
        assert_eq!(client.org_id(), "org-1");
        assert_eq!(client.revocation_epoch(), 5);
        assert!(client.policies().allow_whole_org_share);
        assert!(!client.policies().allow_local_host_drivers);
        assert!(client.policies().allow_local_vault_leases);
        let shares = client.shares();
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].chat_id, "chat-1");
        assert_eq!(shares[0].role, ShareRole::Driver);
        assert_eq!(shares[0].acl_version, 2);
        assert!(client.share("chat-2").is_none());
        assert_eq!(client.features(), OrgFeatures::default());

        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn org_client_parses_hello_features_and_versioned_share_removed_tombstone() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut share = sample_share("chat-1", 100, ShareRole::Driver);
            share.acl_version = 2;
            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "features": {
                        "multiplayer": true,
                        "driving": false,
                        "orgCloud": true,
                        "orgCatalog": false
                    },
                    "shares": [share]
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "share_removed",
                    "chatId": "chat-1",
                    "aclVersion": 3
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            // Stale upsert at version 2 must not resurrect the share removed at version 3.
            let mut stale = sample_share("chat-1", 150, ShareRole::Driver);
            stale.acl_version = 2;
            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "share_upsert",
                    "share": stale
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            // Re-share at version 4 is accepted.
            let mut reshared = sample_share("chat-1", 250, ShareRole::Viewer);
            reshared.acl_version = 4;
            ws.send(WsMessage::Text(
                serde_json::to_string(&serde_json::json!({
                    "type": "share_upsert",
                    "share": reshared
                }))
                .unwrap(),
            ))
            .await
            .unwrap();

            let _ = ws.next().await;
        });

        let client = OrgClient::connect(&format!("ws://{addr}/org/org-1/ws?device=d1"))
            .await
            .unwrap();
        let mut events = client.events();
        tokio::time::timeout(Duration::from_secs(2), async {
            while client.share("chat-1").is_none_or(|s| s.acl_version < 4) {
                let _ = events.recv().await;
            }
        })
        .await
        .expect("org client converged to v4 share");

        assert_eq!(
            client.features(),
            OrgFeatures {
                multiplayer: true,
                driving: false,
                org_cloud: true,
                org_catalog: false,
            }
        );
        assert_eq!(client.removed_share_version("chat-1"), Some(3));
        assert_eq!(client.share("chat-1").unwrap().acl_version, 4);

        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn org_client_refreshes_token_on_401_and_4401_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let token = Arc::new(Mutex::new("stale-token".to_string()));
        let refresh_calls = Arc::new(AtomicUsize::new(0));

        let server = tokio::spawn(async move {
            // Attempt 1: HTTP 401 when stale-token is sent.
            let (stream1, _) = listener.accept().await.unwrap();
            let err = accept_hdr_async(stream1, |req: &Request, resp: Response| {
                let query = req.uri().query().unwrap_or("");
                if query.contains("token=fresh-1") {
                    Ok(resp)
                } else {
                    Err(Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(Some("expired".into()))
                        .unwrap())
                }
            })
            .await;
            assert!(err.is_err());

            // Attempt 2: accepts fresh-1, sends hello, then closes with 4401.
            let (stream2, _) = listener.accept().await.unwrap();
            let mut ws2 = accept_hdr_async(stream2, |req: &Request, resp: Response| {
                let query = req.uri().query().unwrap_or("");
                if query.contains("token=fresh-1") {
                    Ok(resp)
                } else {
                    Err(Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(Some("bad".into()))
                        .unwrap())
                }
            })
            .await
            .unwrap();
            ws2.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [],
                    "revocationEpoch": 1
                })
                .to_string(),
            ))
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(30)).await;
            ws2.close(Some(CloseFrame {
                code: CloseCode::Library(4401),
                reason: "unauthorized".into(),
            }))
            .await
            .unwrap();

            // Attempt 3: after 4401 refresh -> token=fresh-2 -> delivers new share.
            let (stream3, _) = listener.accept().await.unwrap();
            let mut ws3 = accept_hdr_async(stream3, |req: &Request, resp: Response| {
                let query = req.uri().query().unwrap_or("");
                if query.contains("token=fresh-2") {
                    Ok(resp)
                } else {
                    Err(Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(Some("expected fresh-2".into()))
                        .unwrap())
                }
            })
            .await
            .unwrap();
            let s = sample_share("chat-reconnected", 999, ShareRole::Driver);
            ws3.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [s],
                    "revocationEpoch": 2
                })
                .to_string(),
            ))
            .await
            .unwrap();
            let _ = ws3.next().await;
        });

        struct RotatingUrl {
            addr: std::net::SocketAddr,
            token: Arc<Mutex<String>>,
        }
        impl UrlProvider for RotatingUrl {
            fn url(&self) -> BoxFuture<'static, Result<String, SyncError>> {
                let addr = self.addr;
                let tok = lock(&self.token).clone();
                Box::pin(async move { Ok(format!("ws://{addr}/org/org-1/ws?token={tok}&device=d1")) })
            }
        }

        let token_for_refresh = token.clone();
        let refresh_counter = refresh_calls.clone();
        let refresher: OrgTokenRefresher = Arc::new(move || {
            let token_for_refresh = token_for_refresh.clone();
            let count = refresh_counter.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move {
                *lock(&token_for_refresh) = format!("fresh-{count}");
                Ok(())
            })
        });

        let client = OrgClient::connect_via_with_refresh(
            Arc::new(RotatingUrl {
                addr,
                token: token.clone(),
            }),
            None,
            Some(refresher),
        )
        .await
        .unwrap();
        let mut events = client.events();

        // Wait for reconnect after 4401 and delivery of `chat-reconnected`.
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if client.share("chat-reconnected").is_some() {
                    break;
                }
                let _ = events.recv().await;
            }
        })
        .await
        .expect("org client refreshed and reconnected after 4401");

        assert_eq!(refresh_calls.load(Ordering::SeqCst), 2);
        assert_eq!(client.revocation_epoch(), 2);

        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn org_client_tracks_subscription_state_and_hello_unread_notifications() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();

        let server = tokio::spawn(async move {
            // Attempt 1: transient 503 -> Disconnected
            let (stream1, _) = listener.accept().await.unwrap();
            attempts_srv.fetch_add(1, Ordering::SeqCst);
            let _ = accept_hdr_async(stream1, |_req: &Request, _resp: Response| {
                Err(Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .body(Some("unavailable".into()))
                    .unwrap())
            })
            .await;

            // Attempt 2: accepts, sends hello with unreadNotifications, then drops TCP
            let (stream2, _) = listener.accept().await.unwrap();
            attempts_srv.fetch_add(1, Ordering::SeqCst);
            let mut ws2 = tokio_tungstenite::accept_async(stream2).await.unwrap();
            ws2.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [],
                    "revocationEpoch": 1,
                    "unreadNotifications": [{
                        "id": "notif-unread-1",
                        "recipientUserId": "u1",
                        "kind": "mention",
                        "chatId": "chat-1",
                        "actorUserId": "u2",
                        "payload": { "bodyPreview": "missed while offline" },
                        "createdAt": 1234
                    }]
                })
                .to_string(),
            ))
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(ws2);

            // Attempt 3: reconnects, sends hello, then closes with 4403 membership_revoked -> Failed
            let (stream3, _) = listener.accept().await.unwrap();
            attempts_srv.fetch_add(1, Ordering::SeqCst);
            let mut ws3 = tokio_tungstenite::accept_async(stream3).await.unwrap();
            ws3.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [],
                    "revocationEpoch": 2
                })
                .to_string(),
            ))
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            ws3.close(Some(CloseFrame {
                code: CloseCode::Library(4403),
                reason: "membership_revoked".into(),
            }))
            .await
            .unwrap();
            let _ = ws3.next().await;
        });

        let client = OrgClient::spawn(
            Arc::new(StaticUrl(format!("ws://{addr}/org/org-1/ws?device=d1"))),
            None,
            None,
        );
        assert_eq!(client.state().0, SubscriptionState::Loading);
        let mut events = client.events();

        let mut seen_states = Vec::new();
        let mut seen_unread = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match events.recv().await.unwrap() {
                    OrgRoomEvent::Hello {
                        unread_notifications,
                        ..
                    } => {
                        seen_unread.extend(unread_notifications);
                    }
                    OrgRoomEvent::StateChanged { state, .. } => {
                        seen_states.push(state);
                        if state == SubscriptionState::Failed {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("observed Disconnected -> Ready -> Disconnected -> Ready -> Failed");

        assert_eq!(
            seen_states,
            vec![
                SubscriptionState::Disconnected,
                SubscriptionState::Ready,
                SubscriptionState::Disconnected,
                SubscriptionState::Ready,
                SubscriptionState::Failed,
            ]
        );
        assert_eq!(seen_unread.len(), 1);
        assert_eq!(seen_unread[0].id, "notif-unread-1");
        assert!(client.revoked());
        let (final_state, final_err) = client.state();
        assert_eq!(final_state, SubscriptionState::Failed);
        assert!(final_err.as_deref().is_some_and(|e| e.contains("4403")));

        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn org_client_handles_hello_and_live_signing_keys_and_catalog_events() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [],
                    "revocationEpoch": 1,
                    "signingKeys": [
                        {
                            "key": "k1",
                            "fingerprint": "fp-1",
                            "label": "Alice",
                            "addedBy": "u1",
                            "createdAt": 100
                        }
                    ],
                    "catalogItems": [
                        {
                            "kind": "plugin",
                            "id": "p1",
                            "version": "1.0.0",
                            "name": "Plugin One",
                            "description": "",
                            "sha256": "abc",
                            "r2Key": "org-catalog/org-1/plugin/p1/1.0.0",
                            "signingKey": "k1",
                            "signerFingerprint": "fp-1",
                            "signerLabel": "Alice",
                            "signerRevoked": false,
                            "orgVerified": true,
                            "signature": "sig",
                            "recommended": true,
                            "autoLoadCloud": false,
                            "publishedBy": "u1",
                            "publishedAt": 100
                        }
                    ]
                })
                .to_string(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "org_signing_key_updated",
                    "key": {
                        "key": "k1",
                        "fingerprint": "fp-1",
                        "label": "Alice",
                        "addedBy": "u1",
                        "createdAt": 100,
                        "revokedAt": 200,
                        "revokedBy": "u1"
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "org_catalog_updated",
                    "action": "upsert",
                    "item": {
                        "kind": "theme",
                        "id": "t1",
                        "version": "1.0.0",
                        "name": "Acme Dark",
                        "description": "",
                        "sha256": "def",
                        "r2Key": "org-catalog/org-1/theme/t1/1.0.0",
                        "signingKey": "k2",
                        "signerFingerprint": "fp-2",
                        "signerLabel": "Bob",
                        "signerRevoked": false,
                        "orgVerified": true,
                        "signature": "sig2",
                        "recommended": false,
                        "autoLoadCloud": true,
                        "publishedBy": "u2",
                        "publishedAt": 250
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "org_catalog_updated",
                    "action": "delete",
                    "kind": "plugin",
                    "id": "p1",
                    "version": "1.0.0"
                })
                .to_string(),
            ))
            .await
            .unwrap();

            let _ = ws.next().await;
        });

        let client = OrgClient::spawn(
            Arc::new(StaticUrl(format!("ws://{addr}/org/org-1/ws?device=d1"))),
            None,
            None,
        );
        let mut events = client.events();

        let mut saw_hello = false;
        let mut saw_key_update = false;
        let mut saw_upsert = false;
        let mut saw_delete = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !(saw_hello && saw_key_update && saw_upsert && saw_delete) {
                match events.recv().await.unwrap() {
                    OrgRoomEvent::Hello {
                        signing_keys,
                        catalog_items,
                        ..
                    } if signing_keys.len() == 1 && catalog_items.len() == 1 => {
                        saw_hello = true;
                    }
                    OrgRoomEvent::SigningKeyUpdated(k) if k.key == "k1" && k.revoked_at == Some(200) => {
                        saw_key_update = true;
                    }
                    OrgRoomEvent::CatalogUpdated {
                        action,
                        item: Some(it),
                        ..
                    } if action == "upsert" && it.id == "t1" => {
                        saw_upsert = true;
                    }
                    OrgRoomEvent::CatalogUpdated {
                        action,
                        item: None,
                        kind: Some(kind),
                        id: Some(id),
                        ..
                    } if action == "delete" && kind == "plugin" && id == "p1" => {
                        saw_delete = true;
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("received signing key and catalog events");

        let keys = client.signing_keys();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].revoked_at, Some(200));

        let items = client.catalog_items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, OrgCatalogKind::Theme);
        assert_eq!(items[0].id, "t1");

        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn org_client_handles_inbox_hello_counts_notifications_sync_and_visit_updates() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [],
                    "revocationEpoch": 1,
                    "unreadNotifications": [{
                        "id": "n1",
                        "recipientUserId": "u1",
                        "actorUserId": "u2",
                        "kind": "mention",
                        "chatId": "c1",
                        "payload": { "commentId": "cmt1" },
                        "createdAt": 100
                    }],
                    "unreadCount": 14,
                    "visits": [{
                        "chatId": "c1",
                        "userId": "u1",
                        "lastVisitedAt": 90,
                        "lastMessageId": "m3",
                        "lastCommentSeq": 2,
                        "lastReactionSeq": 1,
                        "updatedAt": 90
                    }]
                })
                .to_string(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "notification",
                    "unreadCount": 15,
                    "notification": {
                        "id": "n2",
                        "recipientUserId": "u1",
                        "actorUserId": "u2",
                        "kind": "review_request",
                        "chatId": "c1",
                        "payload": { "commentId": "cmt2" },
                        "createdAt": 200
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "notifications_sync",
                    "unreadCount": 13,
                    "readIds": ["n1", "n2"],
                    "readAt": 250
                })
                .to_string(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "visit_update",
                    "visit": {
                        "chatId": "c1",
                        "userId": "u1",
                        "lastVisitedAt": 300,
                        "lastMessageId": "m5",
                        "lastCommentSeq": 4,
                        "lastReactionSeq": 2,
                        "updatedAt": 300
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            let _ = ws.next().await;
        });

        let client = OrgClient::spawn(
            Arc::new(StaticUrl(format!("ws://{addr}/org/org-1/ws?device=d1"))),
            None,
            None,
        );
        let mut events = client.events();

        let mut saw_hello = false;
        let mut saw_notif_sync_from_notif = false;
        let mut saw_sync_read = false;
        let mut saw_visit = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !(saw_hello && saw_notif_sync_from_notif && saw_sync_read && saw_visit) {
                match events.recv().await.unwrap() {
                    OrgRoomEvent::Hello {
                        unread_count,
                        visits,
                        ..
                    } if unread_count == 14 && visits.len() == 1 && visits[0].last_message_id.as_deref() == Some("m3") => {
                        saw_hello = true;
                    }
                    OrgRoomEvent::NotificationsSync(sync) if sync.unread_count == 15 && sync.read_ids.is_empty() => {
                        saw_notif_sync_from_notif = true;
                    }
                    OrgRoomEvent::NotificationsSync(sync) if sync.unread_count == 13 && sync.read_ids == vec!["n1", "n2"] => {
                        saw_sync_read = true;
                    }
                    OrgRoomEvent::VisitUpdate(visit) if visit.chat_id == "c1" && visit.last_message_id.as_deref() == Some("m5") => {
                        saw_visit = true;
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("received hello count/visits, notification count, sync, and visit_update");

        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn org_client_parses_share_remove_reason_and_child_chat_ids() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let share = sample_share("chat-root", 100, ShareRole::Driver);
            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [share]
                })
                .to_string(),
            ))
            .await
            .unwrap();

            ws.send(WsMessage::Text(
                serde_json::json!({
                    "type": "share_remove",
                    "chatId": "chat-root",
                    "aclVersion": 2,
                    "reason": "chat_deleted",
                    "childChatIds": ["child-1", "child-2"]
                })
                .to_string(),
            ))
            .await
            .unwrap();

            let _ = ws.next().await;
        });

        let client = OrgClient::spawn(
            Arc::new(StaticUrl(format!("ws://{addr}/org/org-1/ws?device=d1"))),
            None,
            None,
        );
        let mut events = client.events();

        let (reason, children) = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let OrgRoomEvent::ShareRemove {
                    chat_id,
                    reason,
                    child_chat_ids,
                } = events.recv().await.unwrap()
                    && chat_id == "chat-root"
                {
                    return (reason, child_chat_ids);
                }
            }
        })
        .await
        .expect("received share_remove with reason and childChatIds");

        assert_eq!(reason.as_deref(), Some("chat_deleted"));
        assert_eq!(children, vec!["child-1".to_string(), "child-2".to_string()]);
        assert!(client.share("chat-root").is_none());

        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn org_client_expires_silent_half_open_socket_after_silence_lease() {
        use tokio_tungstenite::WebSocketStream;
        use tokio_tungstenite::tungstenite::protocol::Role;

        use crate::env::{Clock, NodeSignals, OsEntropy};
        use crate::socket::{Connection, ProgressIo, SILENCE_LEASE};

        struct PausedClock {
            origin: tokio::time::Instant,
            base_wall_ms: i64,
        }

        impl Clock for PausedClock {
            fn wall_ms(&self) -> i64 {
                self.base_wall_ms + self.origin.elapsed().as_millis() as i64
            }

            fn now(&self) -> tokio::time::Instant {
                tokio::time::Instant::now()
            }
        }

        // Offset base_wall_ms by 5s so 15s beats fire at t = 10s, 25s, 40s (all
        // before the 45s SILENCE_LEASE expires).
        let env = SyncEnv::new(
            Arc::new(PausedClock {
                origin: tokio::time::Instant::now(),
                base_wall_ms: 5_000,
            }),
            Arc::new(OsEntropy),
            NodeSignals::isolated(),
        );

        let attempts = Arc::new(AtomicUsize::new(0));
        let silent_pings_received = Arc::new(AtomicUsize::new(0));
        let server_tasks = Arc::new(Mutex::new(Vec::<tokio::task::JoinHandle<()>>::new()));

        struct HalfOpenWsConnector {
            env: SyncEnv,
            attempts: Arc<AtomicUsize>,
            silent_pings_received: Arc<AtomicUsize>,
            server_tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
        }

        impl OrgConnector for HalfOpenWsConnector {
            fn connect(&self) -> BoxFuture<'static, Result<OrgPipe, SyncError>> {
                let env = self.env.clone();
                let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
                let silent_pings = self.silent_pings_received.clone();
                let tasks = self.server_tasks.clone();
                Box::pin(async move {
                    let (client_io, server_io) = tokio::io::duplex(4096);
                    let (client_io, progress) = ProgressIo::new(client_io);
                    let client_ws =
                        WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
                    let mut server_ws =
                        WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;

                    let task = tokio::spawn(async move {
                        server_ws
                            .send(WsMessage::Text(
                                serde_json::json!({
                                    "type": "hello",
                                    "orgId": "org-1",
                                    "shares": [],
                                    "revocationEpoch": attempt as u64
                                })
                                .to_string(),
                            ))
                            .await
                            .unwrap();

                        if attempt == 1 {
                            // Half-open peer: accepts every outbound "ping" frame so writes
                            // succeed immediately, but never replies with "pong" or any frame.
                            while let Some(Ok(frame)) = server_ws.next().await {
                                if matches!(frame, WsMessage::Text(ref t) if t == "ping") {
                                    silent_pings.fetch_add(1, Ordering::SeqCst);
                                }
                            }
                        } else {
                            // Healthy reconnect peer: stay open until client shuts down.
                            while let Some(Ok(frame)) = server_ws.next().await {
                                if matches!(frame, WsMessage::Text(ref t) if t == "ping") {
                                    let _ = server_ws.send(WsMessage::Text("pong".into())).await;
                                }
                            }
                        }
                    });
                    lock(&tasks).push(task);

                    Ok(spawn_ws_pipe(
                        Connection {
                            socket: client_ws,
                            progress,
                        },
                        env,
                    ))
                })
            }
        }

        let connector = Arc::new(HalfOpenWsConnector {
            env: env.clone(),
            attempts: attempts.clone(),
            silent_pings_received: silent_pings_received.clone(),
            server_tasks: server_tasks.clone(),
        });
        let client = OrgClient::spawn_with_connector_and_env(connector, None, None, env);
        let mut events = client.events();

        // 1. Wait for initial Hello (epoch 1).
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let OrgRoomEvent::Hello {
                    revocation_epoch: 1,
                    ..
                } = events.recv().await.unwrap()
                {
                    break;
                }
            }
        })
        .await
        .expect("received initial Hello on attempt 1");
        let connected_at = tokio::time::Instant::now();

        // 2. Under paused virtual time, wait for silence lease to expire despite periodic pings.
        tokio::time::timeout(SILENCE_LEASE + Duration::from_secs(5), async {
            loop {
                if matches!(events.recv().await.unwrap(), OrgRoomEvent::Disconnected) {
                    break;
                }
            }
        })
        .await
        .expect("silent half-open connection must disconnect once SILENCE_LEASE elapses");
        let elapsed = connected_at.elapsed();
        assert!(
            elapsed >= SILENCE_LEASE,
            "disconnected too early: {elapsed:?} < {SILENCE_LEASE:?}"
        );
        assert!(
            elapsed < SILENCE_LEASE + Duration::from_secs(5),
            "disconnected too late: {elapsed:?}"
        );
        assert!(
            silent_pings_received.load(Ordering::SeqCst) >= 2,
            "expected periodic text pings to be sent and accepted before timeout, saw {}",
            silent_pings_received.load(Ordering::SeqCst)
        );

        // 3. Verify OrgClient automatically reconnects and receives Hello (epoch 2).
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let OrgRoomEvent::Hello {
                    revocation_epoch: 2,
                    ..
                } = events.recv().await.unwrap()
                {
                    break;
                }
            }
        })
        .await
        .expect("reconnected and received Hello on attempt 2");

        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(client.revocation_epoch(), 2);
        assert!(client.connected());

        client.shutdown().await;
        for task in lock(&server_tasks).drain(..) {
            task.abort();
        }
    }
}
