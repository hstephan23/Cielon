use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use cielon_proto::{
    ChatVisitCursor, InboxFeedSnapshot, InboxNotificationsPage, NotificationsSyncEvent,
    OrgCatalogItem, OrgCatalogKind, OrgFeatures, OrgNotification, OrgPolicies, OrgSigningKey,
    SessionHostKind, ShareRole, ShareSummary, SharesFeedSnapshot, SubscriptionState,
    WorkspaceScope,
};
use cielon_sync::{OrgClient, OrgRoomEvent, OrgTokenRefresher, SyncError, UrlProvider};

use crate::EngineError;
use crate::auth::{Auth, AuthState};
use crate::doc_host::EdgeConfig;
use crate::http_error::describe_http_error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingDecisionDelivery {
    Delivered,
    RetryOnReconnect,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareRemovalEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acl_version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_chat_ids: Vec<String>,
}

#[derive(Clone)]
pub struct OrgSync {
    inner: Arc<OrgSyncInner>,
}

const MAX_SEEN_NOTIFICATIONS: usize = 4096;

#[derive(Default)]
struct SeenNotifications {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl SeenNotifications {
    fn insert_if_unseen(&mut self, id: &str) -> bool {
        if id.is_empty() {
            return true;
        }
        if !self.set.insert(id.to_string()) {
            return false;
        }
        self.order.push_back(id.to_string());
        while self.order.len() > MAX_SEEN_NOTIFICATIONS {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
        true
    }

    fn clear(&mut self) {
        self.set.clear();
        self.order.clear();
    }
}

#[derive(Default)]
struct OrgCatalogCache {
    org_id: Option<String>,
    keys: Vec<OrgSigningKey>,
    items: Vec<OrgCatalogItem>,
    keys_loaded: bool,
    items_loaded: bool,
    ws_gen: u64,
}

fn sort_signing_keys(keys: &mut Vec<OrgSigningKey>) {
    keys.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.key.cmp(&b.key)));
}

fn sort_catalog_items(items: &mut Vec<OrgCatalogItem>) {
    items.sort_by(|a, b| (a.kind, &a.id, &a.version).cmp(&(b.kind, &b.id, &b.version)));
}

#[derive(Debug, Clone, Copy, Default)]
struct ShareVersionState {
    max_acl_version: u64,
    removed: bool,
}

struct OrgSyncInner {
    scope: WorkspaceScope,
    edge: Option<EdgeConfig>,
    device_id: String,
    http: reqwest::Client,
    auth: Mutex<Option<Auth>>,
    workspace: Mutex<Option<crate::workspace_host::WorkspaceHost>>,
    org_id: Mutex<Option<String>>,
    client: Mutex<Option<Arc<OrgClient>>>,
    feed_lock: Mutex<()>,
    shares_tx: watch::Sender<Vec<ShareSummary>>,
    shares_feed_tx: watch::Sender<SharesFeedSnapshot>,
    share_removals: broadcast::Sender<ShareRemovalEvent>,
    inbox_feed_tx: watch::Sender<InboxFeedSnapshot>,
    ready_epoch_tx: watch::Sender<u64>,
    share_versions: Mutex<HashMap<String, ShareVersionState>>,
    ever_shared_chats: Mutex<HashSet<String>>,
    policies_tx: watch::Sender<OrgPolicies>,
    features_tx: watch::Sender<OrgFeatures>,
    catalog_cache: Mutex<OrgCatalogCache>,
    signing_keys_tx: watch::Sender<(Option<String>, Vec<OrgSigningKey>)>,
    catalog_items_tx: watch::Sender<(Option<String>, Vec<OrgCatalogItem>)>,
    notifications: broadcast::Sender<OrgNotification>,
    seen_notifications: Mutex<SeenNotifications>,
    comment_updates: broadcast::Sender<(String, cielon_proto::SessionComment)>,
    reaction_updates: broadcast::Sender<(String, cielon_proto::MessageReaction)>,
    proposal_updates: broadcast::Sender<(String, cielon_proto::SessionProposal, u64)>,
    control_grant_updates: broadcast::Sender<(String, cielon_proto::ControlGrant)>,
    control_grants_cache: Mutex<HashMap<String, HashMap<String, cielon_proto::ControlGrant>>>,
    children: Mutex<HashMap<String, String>>,
    title_sync_pending: Mutex<HashMap<String, String>>,
    archived_sync_pending: Mutex<HashMap<String, bool>>,
    owner_driven_sync_pending: Mutex<HashMap<String, Option<String>>>,
    member_names: Mutex<HashMap<String, String>>,
    members_fetched_at_ms: Mutex<Option<i64>>,
    disconnected: std::sync::atomic::AtomicBool,
    shutdown: CancellationToken,
    supervisor: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn sort_shares(shares: &mut Vec<ShareSummary>) {
    shares.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.chat_id.cmp(&b.chat_id))
    });
}

fn truncate_utf16(s: &str, max_units: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_units));
    let mut units = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        out.push(ch);
    }
    out
}

fn normalize_share(share: &mut ShareSummary, current_user_id: Option<&str>) {
    if share.role == ShareRole::Unknown
        && let Some(uid) = current_user_id
    {
        if share.owner_user_id == uid {
            share.role = ShareRole::Owner;
        } else if let Some(member) = share.members.iter().find(|m| m.user_id == uid) {
            share.role = member.role;
        }
    }
}

impl OrgSync {
    pub fn disabled() -> Self {
        Self::new(WorkspaceScope::Local, None, String::new())
    }

    pub fn new(scope: WorkspaceScope, edge: Option<EdgeConfig>, device_id: String) -> Self {
        let initial_org = edge.as_ref().and_then(|e| e.org_id.clone());
        let initial_state = if scope == WorkspaceScope::Local || edge.is_none() {
            SubscriptionState::Ready
        } else {
            SubscriptionState::Loading
        };
        let (shares_tx, _) = watch::channel(Vec::new());
        let (shares_feed_tx, _) = watch::channel(SharesFeedSnapshot {
            state: initial_state,
            org_id: initial_org.clone(),
            shares: Vec::new(),
            error: None,
        });
        let (inbox_feed_tx, _) = watch::channel(InboxFeedSnapshot {
            state: initial_state,
            org_id: initial_org.clone(),
            notifications: Vec::new(),
            unread_count: 0,
            visits: Vec::new(),
            sync_seq: 0,
            last_sync: None,
            error: None,
        });
        let (ready_epoch_tx, _) = watch::channel(if initial_state == SubscriptionState::Ready {
            1
        } else {
            0
        });
        let (policies_tx, _) = watch::channel(OrgPolicies::default());
        let (features_tx, _) = watch::channel(OrgFeatures::default());
        let (signing_keys_tx, _) = watch::channel((initial_org.clone(), Vec::new()));
        let (catalog_items_tx, _) = watch::channel((initial_org.clone(), Vec::new()));
        let (notifications, _) = broadcast::channel(64);
        let (share_removals, _) = broadcast::channel(64);
        let (comment_updates, _) = broadcast::channel(128);
        let (reaction_updates, _) = broadcast::channel(128);
        let (proposal_updates, _) = broadcast::channel(128);
        let (control_grant_updates, _) = broadcast::channel(128);
        Self {
            inner: Arc::new(OrgSyncInner {
                scope,
                edge,
                device_id,
                http: reqwest::Client::new(),
                auth: Mutex::new(None),
                workspace: Mutex::new(None),
                org_id: Mutex::new(initial_org.clone()),
                client: Mutex::new(None),
                feed_lock: Mutex::new(()),
                shares_tx,
                shares_feed_tx,
                share_removals,
                inbox_feed_tx,
                ready_epoch_tx,
                share_versions: Mutex::new(HashMap::new()),
                ever_shared_chats: Mutex::new(HashSet::new()),
                policies_tx,
                features_tx,
                catalog_cache: Mutex::new(OrgCatalogCache {
                    org_id: initial_org,
                    ..OrgCatalogCache::default()
                }),
                signing_keys_tx,
                catalog_items_tx,
                notifications,
                seen_notifications: Mutex::new(SeenNotifications::default()),
                comment_updates,
                reaction_updates,
                proposal_updates,
                control_grant_updates,
                control_grants_cache: Mutex::new(HashMap::new()),
                children: Mutex::new(HashMap::new()),
                title_sync_pending: Mutex::new(HashMap::new()),
                archived_sync_pending: Mutex::new(HashMap::new()),
                owner_driven_sync_pending: Mutex::new(HashMap::new()),
                member_names: Mutex::new(HashMap::new()),
                members_fetched_at_ms: Mutex::new(None),
                disconnected: std::sync::atomic::AtomicBool::new(false),
                shutdown: CancellationToken::new(),
                supervisor: Mutex::new(None),
            }),
        }
    }

    pub fn set_workspace(&self, workspace: crate::workspace_host::WorkspaceHost) {
        *lock(&self.inner.workspace) = Some(workspace);
    }

    pub fn subscribe_share_removals(&self) -> broadcast::Receiver<ShareRemovalEvent> {
        self.inner.share_removals.subscribe()
    }

    pub fn attach_auth(&self, auth: Auth) {
        if let Some(org) = auth.state().org_id().map(ToOwned::to_owned)
            && !org.trim().is_empty()
        {
            let prev = lock(&self.inner.org_id).clone();
            *lock(&self.inner.org_id) = Some(org.clone());
            if prev.as_deref() != Some(org.as_str()) {
                self.clear_catalog_cache(Some(org));
            }
        }
        *lock(&self.inner.auth) = Some(auth.clone());

        if self.inner.scope != WorkspaceScope::Synced {
            return;
        }
        let Some(edge) = self.inner.edge.clone() else {
            return;
        };
        if auth.is_runner() {
            return;
        }
        self.spawn_supervisor(edge, Some(auth));
    }

    /// Starts the background `/org/{orgId}/ws` client directly against an
    /// `EdgeConfig` (used in unit tests without full WorkOS `Auth`).
    pub fn start_with_edge(&self, edge: EdgeConfig) {
        if let Some(org) = edge.org_id.clone() {
            *lock(&self.inner.org_id) = Some(org);
        }
        self.spawn_supervisor(edge, None);
    }

    fn spawn_supervisor(&self, edge: EdgeConfig, auth: Option<Auth>) {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let existing = lock(&self.inner.supervisor).take();
            if let Some(task) = existing {
                task.abort();
            }
            let org_sync = self.clone();
            let handle = rt.spawn(async move {
                org_sync.supervise(edge, auth).await;
            });
            *lock(&self.inner.supervisor) = Some(handle);
        }
    }

    async fn supervise(self, edge: EdgeConfig, auth: Option<Auth>) {
        let mut auth_rx = auth.as_ref().map(Auth::watch_state);
        loop {
            if self.inner.shutdown.is_cancelled()
                || self
                    .inner
                    .disconnected
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return;
            }
            let active_org = match &auth {
                Some(auth) => match auth.state() {
                    AuthState::SignedIn { org_id, .. } => {
                        org_id.filter(|id| !id.trim().is_empty())
                    }
                    _ => None,
                },
                None => lock(&self.inner.org_id)
                    .clone()
                    .filter(|id| !id.trim().is_empty())
                    .or_else(|| edge.org_id.clone()),
            };
            *lock(&self.inner.org_id) = active_org.clone();

            let Some(org_id) = active_org else {
                lock(&self.inner.seen_notifications).clear();
                lock(&self.inner.control_grants_cache).clear();
                lock(&self.inner.member_names).clear();
                *lock(&self.inner.members_fetched_at_ms) = None;
                self.clear_catalog_cache(None);
                self.inner.policies_tx.send_replace(OrgPolicies::default());
                self.inner.features_tx.send_replace(OrgFeatures::default());
                self.reset_share_versions_and_feed(SubscriptionState::Ready, None, None);
                *lock(&self.inner.client) = None;
                let Some(rx) = auth_rx.as_mut() else {
                    return;
                };
                tokio::select! {
                    _ = self.inner.shutdown.cancelled() => return,
                    res = rx.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                }
                continue;
            };

            let org_changed = self.shares_feed_snapshot().org_id.as_deref() != Some(org_id.as_str());
            if org_changed {
                lock(&self.inner.seen_notifications).clear();
                lock(&self.inner.control_grants_cache).clear();
                lock(&self.inner.member_names).clear();
                *lock(&self.inner.members_fetched_at_ms) = None;
                self.clear_catalog_cache(Some(org_id.clone()));
                self.inner.policies_tx.send_replace(OrgPolicies::default());
                self.inner.features_tx.send_replace(OrgFeatures::default());
            }
            self.set_feed_state(
                SubscriptionState::Loading,
                Some(org_id.clone()),
                org_changed,
                None,
            );

            let url: Arc<dyn UrlProvider> = edge.room_url(format!("/org/{org_id}/ws"));
            let refresher: Option<OrgTokenRefresher> = auth.as_ref().map(|auth| {
                let auth = auth.clone();
                Arc::new(move || {
                    let auth = auth.clone();
                    Box::pin(async move {
                        auth.force_refresh_access_token()
                            .await
                            .map(|_| ())
                            .map_err(SyncError::from)
                    }) as futures::future::BoxFuture<'static, Result<(), SyncError>>
                }) as OrgTokenRefresher
            });
            let client = Arc::new(OrgClient::spawn(url, edge.token_changes(), refresher));
            let mut events = client.events();
            *lock(&self.inner.client) = Some(client.clone());

            loop {
                let current_org = org_id.as_str();
                tokio::select! {
                    _ = self.inner.shutdown.cancelled() => {
                        *lock(&self.inner.client) = None;
                        return;
                    }
                    changed = wait_auth_state_change(&mut auth_rx) => {
                        if !changed {
                            return;
                        }
                        let next_org = auth_rx.as_ref().and_then(|rx| match &*rx.borrow() {
                            AuthState::SignedIn { org_id, .. } => org_id.clone(),
                            _ => None,
                        });
                        if next_org.as_deref() != Some(current_org) {
                            break;
                        }
                    }
                    ev = events.recv() => match ev {
                        Ok(OrgRoomEvent::Hello {
                            org_id: hello_org_id,
                            policies,
                            features,
                            shares,
                            unread_notifications,
                            unread_count,
                            visits,
                            signing_keys,
                            catalog_items,
                            ..
                        }) => {
                            let resolved_org = if hello_org_id.is_empty() {
                                org_id.clone()
                            } else {
                                hello_org_id
                            };
                            *lock(&self.inner.org_id) = Some(resolved_org.clone());
                            self.inner.policies_tx.send_replace(policies);
                            self.inner.features_tx.send_replace(features);
                            let _hello_gen = self.apply_hello_catalog(
                                &resolved_org,
                                signing_keys,
                                catalog_items,
                            );
                            self.update_feed_with_shares(
                                shares,
                                SubscriptionState::Ready,
                                Some(resolved_org.clone()),
                                None,
                            );
                            self.apply_inbox_hello(
                                resolved_org,
                                unread_notifications.clone(),
                                unread_count,
                                visits,
                            );
                            self.forward_notifications(unread_notifications);
                        }
                        Ok(OrgRoomEvent::PolicyUpdate(policies)) => {
                            self.inner.policies_tx.send_replace(policies);
                        }
                        Ok(OrgRoomEvent::ShareUpsert(share)) => {
                            self.upsert_share_cache(share);
                        }
                        Ok(OrgRoomEvent::ShareRemove {
                            chat_id,
                            reason,
                            child_chat_ids,
                        }) => {
                            let acl_version = client.removed_share_version(&chat_id);
                            if let Some(all_children) = self.remove_share_cache_with_children(
                                &chat_id,
                                acl_version,
                                &child_chat_ids,
                            ) {
                                self.purge_inbox_chat_and_children(&chat_id, &all_children);
                                let _ = self.inner.share_removals.send(ShareRemovalEvent {
                                    kind: "share_remove".into(),
                                    org_id: self.active_org_id(),
                                    chat_id,
                                    acl_version,
                                    reason,
                                    child_chat_ids: all_children,
                                });
                            }
                        }
                        Ok(OrgRoomEvent::Notification(notification)) => {
                            self.upsert_inbox_notification(notification.clone());
                            self.forward_notifications(vec![notification]);
                        }
                        Ok(OrgRoomEvent::NotificationsSync(sync)) => {
                            self.apply_notifications_sync(sync);
                        }
                        Ok(OrgRoomEvent::VisitUpdate(visit)) => {
                            self.upsert_inbox_visit(visit);
                        }
                        Ok(OrgRoomEvent::SigningKeyUpdated(key)) => {
                            self.apply_signing_key_updated(&org_id, key);
                        }
                        Ok(OrgRoomEvent::CatalogUpdated {
                            action,
                            item,
                            kind,
                            id,
                            version,
                        }) => {
                            self.apply_catalog_updated(
                                &org_id,
                                &action,
                                item,
                                kind.as_deref(),
                                id.as_deref(),
                                version.as_deref(),
                            );
                        }
                        Ok(OrgRoomEvent::Disconnected) => {
                            self.set_feed_state(
                                SubscriptionState::Disconnected,
                                Some(org_id.clone()),
                                false,
                                Some("disconnected".into()),
                            );
                        }
                        Ok(OrgRoomEvent::AuthRejected) => {
                            let err = client
                                .state()
                                .1
                                .or_else(|| Some("auth rejected".into()));
                            self.clear_catalog_cache(Some(org_id.clone()));
                            self.inner.policies_tx.send_replace(OrgPolicies::default());
                            self.inner.features_tx.send_replace(OrgFeatures::default());
                            self.set_feed_state(
                                SubscriptionState::Failed,
                                Some(org_id.clone()),
                                true,
                                err,
                            );
                        }
                        Ok(OrgRoomEvent::StateChanged { state, error }) => match state {
                            SubscriptionState::Loading => {
                                self.set_feed_state(
                                    SubscriptionState::Loading,
                                    Some(org_id.clone()),
                                    false,
                                    None,
                                );
                            }
                            SubscriptionState::Ready => {
                                self.set_feed_state(
                                    SubscriptionState::Ready,
                                    Some(org_id.clone()),
                                    false,
                                    None,
                                );
                            }
                            SubscriptionState::Disconnected => {
                                self.set_feed_state(
                                    SubscriptionState::Disconnected,
                                    Some(org_id.clone()),
                                    false,
                                    error.or_else(|| Some("disconnected".into())),
                                );
                            }
                            SubscriptionState::Failed => {
                                self.clear_catalog_cache(Some(org_id.clone()));
                                self.inner.policies_tx.send_replace(OrgPolicies::default());
                                self.inner.features_tx.send_replace(OrgFeatures::default());
                                self.set_feed_state(
                                    SubscriptionState::Failed,
                                    Some(org_id.clone()),
                                    true,
                                    error,
                                );
                            }
                            SubscriptionState::Unknown => {
                                self.set_feed_state(
                                    SubscriptionState::Unknown,
                                    Some(org_id.clone()),
                                    false,
                                    error,
                                );
                            }
                        },
                        Ok(OrgRoomEvent::MemberRevoked { .. })
                        | Ok(OrgRoomEvent::Connected) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let (state, error) = client.state();
                            let clear = state == SubscriptionState::Failed;
                            let shares = if clear { Vec::new() } else { client.shares() };
                            if clear {
                                self.clear_catalog_cache(Some(org_id.clone()));
                            } else {
                                let lagged_gen = self.apply_hello_catalog(
                                    &org_id,
                                    client.signing_keys(),
                                    client.catalog_items(),
                                );
                                if self.inner.edge.is_some() {
                                    let org_sync_bg = self.clone();
                                    let org_bg = org_id.clone();
                                    tokio::spawn(async move {
                                        org_sync_bg
                                            .refresh_catalog_if_unchanged(&org_bg, lagged_gen)
                                            .await;
                                    });
                                }
                            }
                            self.update_feed_with_shares(
                                shares,
                                state,
                                Some(org_id.clone()),
                                error,
                            );
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
            *lock(&self.inner.client) = None;
        }
    }

    pub fn disconnect(&self) {
        self.inner
            .disconnected
            .store(true, std::sync::atomic::Ordering::Release);
        let task = lock(&self.inner.supervisor).take();
        if let Some(task) = task {
            task.abort();
        }
        *lock(&self.inner.client) = None;
        if !self.inner.shutdown.is_cancelled() && self.inner.scope != WorkspaceScope::Local {
            self.set_feed_state(
                SubscriptionState::Disconnected,
                self.active_org_id(),
                false,
                Some("disconnected".into()),
            );
        }
    }

    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
        self.disconnect();
    }

    pub fn watch_shares(&self) -> watch::Receiver<Vec<ShareSummary>> {
        self.inner.shares_tx.subscribe()
    }

    pub fn shares_snapshot(&self) -> Vec<ShareSummary> {
        self.inner.shares_tx.borrow().clone()
    }

    pub fn watch_shares_feed(&self) -> watch::Receiver<SharesFeedSnapshot> {
        self.inner.shares_feed_tx.subscribe()
    }

    pub fn shares_feed_snapshot(&self) -> SharesFeedSnapshot {
        self.inner.shares_feed_tx.borrow().clone()
    }

    pub fn watch_policies(&self) -> watch::Receiver<OrgPolicies> {
        self.inner.policies_tx.subscribe()
    }

    pub fn policies_snapshot(&self) -> OrgPolicies {
        self.inner.policies_tx.borrow().clone()
    }

    pub fn watch_features(&self) -> watch::Receiver<OrgFeatures> {
        self.inner.features_tx.subscribe()
    }

    pub fn features(&self) -> OrgFeatures {
        self.inner.features_tx.borrow().clone()
    }

    pub async fn fetch_policies(&self) -> Result<(OrgPolicies, OrgFeatures), EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            #[serde(default)]
            policies: OrgPolicies,
            #[serde(default)]
            features: Option<OrgFeatures>,
        }
        let org_id = self.require_org_id()?;
        let path = format!("/org/{org_id}/policies");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed policies response: {}",
                describe_http_error(e)
            ))
        })?;
        let features = resp.features.unwrap_or_default();
        self.inner.policies_tx.send_replace(resp.policies.clone());
        self.inner.features_tx.send_replace(features.clone());
        Ok((resp.policies, features))
    }

    pub fn watch_signing_keys(&self) -> watch::Receiver<(Option<String>, Vec<OrgSigningKey>)> {
        self.inner.signing_keys_tx.subscribe()
    }

    pub fn signing_keys_snapshot(&self) -> (Option<String>, Vec<OrgSigningKey>) {
        self.inner.signing_keys_tx.borrow().clone()
    }

    pub fn signing_keys_loaded(&self) -> bool {
        lock(&self.inner.catalog_cache).keys_loaded
    }

    pub fn watch_catalog_items(&self) -> watch::Receiver<(Option<String>, Vec<OrgCatalogItem>)> {
        self.inner.catalog_items_tx.subscribe()
    }

    pub fn catalog_items_snapshot(&self) -> (Option<String>, Vec<OrgCatalogItem>) {
        self.inner.catalog_items_tx.borrow().clone()
    }

    pub fn org_signing_key_for(&self, key: &str) -> Option<(Option<String>, OrgSigningKey)> {
        let (org_id, keys) = self.signing_keys_snapshot();
        keys.into_iter()
            .find(|k| k.key == key)
            .map(|found| (org_id, found))
    }

    pub fn seed_signing_keys_for_test(&self, org_id: Option<&str>, mut keys: Vec<OrgSigningKey>) {
        let resolved_org = org_id
            .map(str::to_owned)
            .or_else(|| self.active_org_id());
        if let Some(ref org) = resolved_org {
            *lock(&self.inner.org_id) = Some(org.clone());
        }
        sort_signing_keys(&mut keys);
        let mut cache = lock(&self.inner.catalog_cache);
        cache.org_id = resolved_org;
        cache.keys = keys;
        cache.keys_loaded = true;
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        self.publish_catalog_caches_locked(&cache);
    }

    pub fn seed_catalog_items_for_test(&self, org_id: Option<&str>, mut items: Vec<OrgCatalogItem>) {
        let resolved_org = org_id
            .map(str::to_owned)
            .or_else(|| self.active_org_id());
        if let Some(ref org) = resolved_org {
            *lock(&self.inner.org_id) = Some(org.clone());
        }
        sort_catalog_items(&mut items);
        let mut cache = lock(&self.inner.catalog_cache);
        cache.org_id = resolved_org;
        cache.items = items;
        cache.items_loaded = true;
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        self.publish_catalog_caches_locked(&cache);
    }

    fn publish_catalog_caches_locked(&self, cache: &OrgCatalogCache) {
        let keys_val = (cache.org_id.clone(), cache.keys.clone());
        self.inner.signing_keys_tx.send_if_modified(|cur| {
            if *cur == keys_val {
                false
            } else {
                *cur = keys_val;
                true
            }
        });
        let items_val = (cache.org_id.clone(), cache.items.clone());
        self.inner.catalog_items_tx.send_if_modified(|cur| {
            if *cur == items_val {
                false
            } else {
                *cur = items_val;
                true
            }
        });
    }

    fn clear_catalog_cache(&self, next_org: Option<String>) {
        let mut cache = lock(&self.inner.catalog_cache);
        cache.org_id = next_org;
        cache.keys.clear();
        cache.items.clear();
        cache.keys_loaded = false;
        cache.items_loaded = false;
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        self.publish_catalog_caches_locked(&cache);
    }

    fn apply_hello_catalog(
        &self,
        org_id: &str,
        mut keys: Vec<OrgSigningKey>,
        mut items: Vec<OrgCatalogItem>,
    ) -> u64 {
        sort_signing_keys(&mut keys);
        sort_catalog_items(&mut items);
        let mut cache = lock(&self.inner.catalog_cache);
        cache.org_id = Some(org_id.to_owned());
        cache.keys = keys;
        cache.items = items;
        cache.keys_loaded = true;
        cache.items_loaded = true;
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        let ws_gen = cache.ws_gen;
        self.publish_catalog_caches_locked(&cache);
        ws_gen
    }

    fn apply_signing_key_updated(&self, org_id: &str, key: OrgSigningKey) {
        let mut cache = lock(&self.inner.catalog_cache);
        if cache.org_id.as_deref() != Some(org_id) {
            cache.org_id = Some(org_id.to_owned());
            cache.keys.clear();
            cache.items.clear();
        }
        if let Some(pos) = cache.keys.iter().position(|k| k.key == key.key) {
            cache.keys[pos] = key.clone();
        } else {
            cache.keys.push(key.clone());
        }
        sort_signing_keys(&mut cache.keys);
        let revoked = key.revoked_at.is_some();
        for item in &mut cache.items {
            if item.signing_key == key.key {
                item.signer_revoked = revoked;
                item.org_verified = !revoked;
                item.signer_label = key.label.clone();
                item.signer_fingerprint = key.fingerprint.clone();
            }
        }
        cache.keys_loaded = true;
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        self.publish_catalog_caches_locked(&cache);
    }

    fn apply_catalog_updated(
        &self,
        org_id: &str,
        action: &str,
        item: Option<OrgCatalogItem>,
        kind: Option<&str>,
        id: Option<&str>,
        version: Option<&str>,
    ) {
        let mut cache = lock(&self.inner.catalog_cache);
        if cache.org_id.as_deref() != Some(org_id) {
            cache.org_id = Some(org_id.to_owned());
            cache.keys.clear();
            cache.items.clear();
        }
        if action == "delete" || item.is_none() {
            if let (Some(kind_s), Some(id_s)) = (kind, id) {
                cache.items.retain(|it| {
                    !(it.kind.as_str() == kind_s
                        && it.id == id_s
                        && version.is_none_or(|v| v == it.version))
                });
            }
        } else if let Some(updated) = item {
            if let Some(pos) = cache
                .items
                .iter()
                .position(|it| it.kind == updated.kind && it.id == updated.id && it.version == updated.version)
            {
                cache.items[pos] = updated;
            } else {
                cache.items.push(updated);
            }
            sort_catalog_items(&mut cache.items);
            cache.items_loaded = true;
        }
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        self.publish_catalog_caches_locked(&cache);
    }

    async fn refresh_catalog_if_unchanged(&self, org_id: &str, expected_gen: u64) {
        let keys_path = format!("/org/{org_id}/signing-keys");
        let catalog_path = format!("/org/{org_id}/catalog");
        let (keys_res, catalog_res) = tokio::join!(
            self.http_send(reqwest::Method::GET, &keys_path, None),
            self.http_send(reqwest::Method::GET, &catalog_path, None),
        );
        let fetched_keys = match keys_res {
            Ok(res) if res.status().is_success() => res
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<Vec<OrgSigningKey>>(v.get("keys")?.clone()).ok()),
            _ => None,
        };
        let fetched_items = match catalog_res {
            Ok(res) if res.status().is_success() => res
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<Vec<OrgCatalogItem>>(v.get("items")?.clone()).ok()),
            _ => None,
        };
        if fetched_keys.is_none() && fetched_items.is_none() {
            return;
        }
        let mut cache = lock(&self.inner.catalog_cache);
        if cache.org_id.as_deref() != Some(org_id) || cache.ws_gen != expected_gen {
            return;
        }
        if let Some(mut keys) = fetched_keys {
            sort_signing_keys(&mut keys);
            cache.keys = keys;
            cache.keys_loaded = true;
        }
        if let Some(mut items) = fetched_items {
            sort_catalog_items(&mut items);
            cache.items = items;
            cache.items_loaded = true;
        }
        self.publish_catalog_caches_locked(&cache);
    }

    pub(crate) fn replace_signing_keys_cache_for_org(
        &self,
        org_id: &str,
        mut keys: Vec<OrgSigningKey>,
    ) {
        if self.active_org_id().as_deref() != Some(org_id) {
            return;
        }
        sort_signing_keys(&mut keys);
        let mut cache = lock(&self.inner.catalog_cache);
        if cache.org_id.as_deref() != Some(org_id) {
            cache.org_id = Some(org_id.to_owned());
            cache.items.clear();
            cache.items_loaded = false;
        }
        cache.keys = keys;
        cache.keys_loaded = true;
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        self.publish_catalog_caches_locked(&cache);
    }

    pub(crate) fn upsert_signing_key_cache_for_org(&self, org_id: &str, key: OrgSigningKey) {
        if self.active_org_id().as_deref() != Some(org_id) {
            return;
        }
        self.apply_signing_key_updated(org_id, key);
    }

    pub(crate) fn replace_catalog_items_cache_for_org(
        &self,
        org_id: &str,
        mut items: Vec<OrgCatalogItem>,
    ) {
        if self.active_org_id().as_deref() != Some(org_id) {
            return;
        }
        sort_catalog_items(&mut items);
        let mut cache = lock(&self.inner.catalog_cache);
        if cache.org_id.as_deref() != Some(org_id) {
            cache.org_id = Some(org_id.to_owned());
            cache.keys.clear();
            cache.keys_loaded = false;
        }
        cache.items = items;
        cache.items_loaded = true;
        cache.ws_gen = cache.ws_gen.wrapping_add(1);
        self.publish_catalog_caches_locked(&cache);
    }

    pub(crate) fn upsert_catalog_item_cache_for_org(&self, org_id: &str, item: OrgCatalogItem) {
        if self.active_org_id().as_deref() != Some(org_id) {
            return;
        }
        self.apply_catalog_updated(org_id, "upsert", Some(item), None, None, None);
    }

    pub(crate) fn remove_catalog_item_cache_for_org(
        &self,
        org_id: &str,
        kind: OrgCatalogKind,
        id: &str,
        version: &str,
    ) {
        if self.active_org_id().as_deref() != Some(org_id) {
            return;
        }
        self.apply_catalog_updated(
            org_id,
            "delete",
            None,
            Some(kind.as_str()),
            Some(id),
            Some(version),
        );
    }

    pub fn watch_inbox_feed(&self) -> watch::Receiver<InboxFeedSnapshot> {
        self.inner.inbox_feed_tx.subscribe()
    }

    pub fn inbox_feed_snapshot(&self) -> InboxFeedSnapshot {
        self.inner.inbox_feed_tx.borrow().clone()
    }

    pub(crate) fn watch_ready_epoch(&self) -> watch::Receiver<u64> {
        self.inner.ready_epoch_tx.subscribe()
    }

    pub fn subscribe_notifications(&self) -> broadcast::Receiver<OrgNotification> {
        self.inner.notifications.subscribe()
    }

    pub fn subscribe_comment_updates(
        &self,
    ) -> broadcast::Receiver<(String, cielon_proto::SessionComment)> {
        self.inner.comment_updates.subscribe()
    }

    pub fn subscribe_reaction_updates(
        &self,
    ) -> broadcast::Receiver<(String, cielon_proto::MessageReaction)> {
        self.inner.reaction_updates.subscribe()
    }

    pub fn subscribe_proposal_updates(
        &self,
    ) -> broadcast::Receiver<(String, cielon_proto::SessionProposal, u64)> {
        self.inner.proposal_updates.subscribe()
    }

    pub fn subscribe_control_grant_updates(
        &self,
    ) -> broadcast::Receiver<(String, cielon_proto::ControlGrant)> {
        self.inner.control_grant_updates.subscribe()
    }

    pub fn record_control_grant_update(&self, chat_id: &str, grant: cielon_proto::ControlGrant) {
        let mut cache = lock(&self.inner.control_grants_cache);
        let by_id = cache.entry(chat_id.to_string()).or_default();
        if let Some(merged) = cielon_proto::merge_control_grant(by_id.get(&grant.id), grant) {
            by_id.insert(merged.id.clone(), merged.clone());
            drop(cache);
            let _ = self
                .inner
                .control_grant_updates
                .send((chat_id.to_string(), merged));
        }
    }

    pub fn has_active_control_grant_for_user(&self, chat_id: &str, user_id: &str) -> bool {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let cache = lock(&self.inner.control_grants_cache);
        cache.get(chat_id).is_some_and(|by_id| {
            by_id
                .values()
                .any(|g| g.requester_user_id == user_id && g.is_active_at(now_ms))
        })
    }

    pub fn has_active_control_grant_for_current_user(&self, chat_id: &str) -> bool {
        let Some(uid) = self.current_user_id() else {
            return false;
        };
        self.has_active_control_grant_for_user(chat_id, &uid)
    }

    pub fn cached_control_grants(&self, chat_id: &str) -> Vec<cielon_proto::ControlGrant> {
        let cache = lock(&self.inner.control_grants_cache);
        let mut out: Vec<_> = cache
            .get(chat_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        out.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub fn seed_shares_for_test(&self, shares: Vec<ShareSummary>) {
        {
            let _guard = lock(&self.inner.feed_lock);
            lock(&self.inner.share_versions).clear();
        }
        self.update_feed_with_shares(
            shares,
            SubscriptionState::Ready,
            self.active_org_id(),
            None,
        );
    }

    pub fn seed_policies_for_test(&self, org_id: Option<&str>, policies: OrgPolicies) {
        if let Some(org) = org_id.map(str::trim).filter(|o| !o.is_empty()) {
            *lock(&self.inner.org_id) = Some(org.to_owned());
        }
        self.inner.policies_tx.send_replace(policies);
    }

    pub fn seed_features_for_test(&self, org_id: Option<&str>, features: OrgFeatures) {
        if let Some(org) = org_id.map(str::trim).filter(|o| !o.is_empty()) {
            *lock(&self.inner.org_id) = Some(org.to_owned());
        }
        self.inner.features_tx.send_replace(features);
    }

    pub fn direct_share_for(&self, chat_id: &str) -> Option<ShareSummary> {
        self.inner
            .shares_tx
            .borrow()
            .iter()
            .find(|s| s.chat_id == chat_id)
            .cloned()
    }

    pub fn share_for(&self, chat_id: &str) -> Option<ShareSummary> {
        let shares = self.inner.shares_tx.borrow();
        if let Some(direct) = shares.iter().find(|s| s.chat_id == chat_id) {
            return Some(direct.clone());
        }
        if let Some(root) = lock(&self.inner.children).get(chat_id).cloned()
            && let Some(parent_share) = shares
                .iter()
                .find(|s| s.chat_id == root || s.root_chat_id == root)
        {
            return Some(parent_share.clone());
        }
        if let Some((parent, _)) = chat_id.rsplit_once("--sub--") {
            drop(shares);
            return self.share_for(parent);
        }
        None
    }

    pub fn shares_feed_state(&self) -> SubscriptionState {
        self.inner.shares_feed_tx.borrow().state
    }

    pub fn set_shares_feed_state_for_test(&self, state: SubscriptionState) {
        self.inner.shares_feed_tx.send_modify(|feed| {
            feed.state = state;
        });
    }

    pub fn was_share_removed_or_known(&self, chat_id: &str) -> bool {
        if lock(&self.inner.ever_shared_chats).contains(chat_id)
            || lock(&self.inner.share_versions).contains_key(chat_id)
        {
            return true;
        }
        if let Some(root) = lock(&self.inner.children).get(chat_id).cloned()
            && (lock(&self.inner.ever_shared_chats).contains(&root)
                || lock(&self.inner.share_versions).contains_key(&root))
        {
            return true;
        }
        if let Some((parent, _)) = chat_id.rsplit_once("--sub--") {
            return self.was_share_removed_or_known(parent);
        }
        false
    }

    pub fn is_share_explicitly_removed(&self, chat_id: &str) -> bool {
        if lock(&self.inner.share_versions)
            .get(chat_id)
            .is_some_and(|v| v.removed)
        {
            return true;
        }
        if let Some(root) = lock(&self.inner.children).get(chat_id).cloned()
            && lock(&self.inner.share_versions)
                .get(&root)
                .is_some_and(|v| v.removed)
        {
            return true;
        }
        if let Some((parent, _)) = chat_id.rsplit_once("--sub--") {
            return self.is_share_explicitly_removed(parent);
        }
        false
    }

    pub fn is_read_only(&self, chat_id: &str) -> bool {
        self.share_for(chat_id).is_some_and(|s| s.is_read_only())
    }

    pub fn sync_share_archived(&self, chat_id: &str, archived: bool) {
        if chat_id.is_empty() {
            return;
        }
        let Some(share) = self.direct_share_for(chat_id) else {
            return;
        };
        if share.role != ShareRole::Owner {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.inner.edge.is_none() || self.active_org_id().is_none() {
            return;
        }
        let should_spawn = {
            let mut pending = lock(&self.inner.archived_sync_pending);
            let already_running = pending.contains_key(chat_id);
            if !already_running && share.archived == archived {
                return;
            }
            pending.insert(chat_id.to_string(), archived);
            !already_running
        };
        if !should_spawn {
            return;
        }
        let org_sync = self.clone();
        let chat = chat_id.to_string();
        rt.spawn(async move {
            loop {
                if org_sync.inner.shutdown.is_cancelled() {
                    lock(&org_sync.inner.archived_sync_pending).remove(&chat);
                    return;
                }
                let next_archived = lock(&org_sync.inner.archived_sync_pending)
                    .get(&chat)
                    .copied();
                let Some(next_archived) = next_archived else {
                    return;
                };
                if let Err(err) = org_sync
                    .update_share(&chat, serde_json::json!({ "archived": next_archived }))
                    .await
                {
                    tracing::debug!(
                        chat = %chat,
                        archived = next_archived,
                        error = %err,
                        "org share archived sync failed"
                    );
                }
                let mut pending = lock(&org_sync.inner.archived_sync_pending);
                if pending.get(&chat).copied() == Some(next_archived) {
                    pending.remove(&chat);
                    return;
                }
            }
        });
    }

    pub fn note_share_child(&self, child_chat_id: &str, root_chat_id: &str) {
        if child_chat_id.is_empty() || root_chat_id.is_empty() || child_chat_id == root_chat_id {
            return;
        }
        lock(&self.inner.children).insert(child_chat_id.to_string(), root_chat_id.to_string());
    }

    fn owned_ancestor_share(&self, chat_id: &str) -> Option<ShareSummary> {
        if let Some(share) = self.share_for(chat_id)
            && share.role == ShareRole::Owner
            && share.chat_id != chat_id
        {
            return Some(share);
        }
        let ws = lock(&self.inner.workspace).clone()?;
        let mut cur = chat_id.to_string();
        let mut seen = HashSet::new();
        for _ in 0..12 {
            if !seen.insert(cur.clone()) {
                break;
            }
            let Ok(Some(chat)) = ws.chat(&cur) else {
                break;
            };
            let Some(parent) = chat.parent_chat_id else {
                break;
            };
            if let Some(share) = self.direct_share_for(&parent)
                && share.role == ShareRole::Owner
            {
                return Some(share);
            }
            cur = parent;
        }
        None
    }

    pub fn delete_share_on_chat_delete(&self, chat_id: &str, child_ids: &[String]) {
        if chat_id.is_empty() {
            return;
        }
        let owned_root = self
            .direct_share_for(chat_id)
            .filter(|s| s.role == ShareRole::Owner);
        let owned_child_shares: Vec<String> = child_ids
            .iter()
            .filter(|cid| {
                self.direct_share_for(cid)
                    .is_some_and(|s| s.role == ShareRole::Owner)
            })
            .cloned()
            .collect();

        if owned_root.is_some() {
            // Owned root share deleted: immediately purge root + children from local cache & inbox,
            // then notify OrgRoom to delete share, cascade children, and purge ChatRoom.
            let all_children = self
                .remove_share_cache_with_children(chat_id, None, child_ids)
                .unwrap_or_else(|| child_ids.to_vec());
            self.purge_inbox_chat_and_children(chat_id, &all_children);
            let _ = self.inner.share_removals.send(ShareRemovalEvent {
                kind: "share_remove".into(),
                org_id: self.active_org_id(),
                chat_id: chat_id.to_string(),
                acl_version: None,
                reason: Some("chat_deleted".into()),
                child_chat_ids: all_children,
            });
            for extra in &owned_child_shares {
                if extra != chat_id {
                    self.remove_share_cache_with_children(extra, None, &[]);
                    self.purge_inbox_chat_and_children(extra, &[]);
                }
            }
            let Ok(rt) = tokio::runtime::Handle::try_current() else {
                return;
            };
            if self.inner.edge.is_none() || self.active_org_id().is_none() {
                return;
            }
            let org_sync = self.clone();
            let root_id = chat_id.to_string();
            rt.spawn(async move {
                if let Err(err) = org_sync
                    .send_delete_share_http(&root_id, Some("chat_deleted"), true, false)
                    .await
                {
                    tracing::debug!(
                        chat = %root_id,
                        error = %err,
                        "org share delete on chat deletion failed"
                    );
                }
                for extra in owned_child_shares {
                    if extra != root_id
                        && let Err(err) = org_sync
                            .send_delete_share_http(&extra, Some("chat_deleted"), true, false)
                            .await
                    {
                        tracing::debug!(
                            chat = %extra,
                            error = %err,
                            "org child share delete on chat deletion failed"
                        );
                    }
                }
            });
            return;
        }

        // Not a direct owned root share: check whether this chat is a child of an owned share
        // (and also handle any independently shared descendants).
        let is_child_of_owned = self.owned_ancestor_share(chat_id).is_some();
        if is_child_of_owned {
            {
                let mut children_map = lock(&self.inner.children);
                children_map.remove(chat_id);
                for cid in child_ids {
                    children_map.remove(cid);
                }
            }
            {
                let mut grants = lock(&self.inner.control_grants_cache);
                grants.remove(chat_id);
                for cid in child_ids {
                    grants.remove(cid);
                }
            }
            self.purge_inbox_chat_and_children(chat_id, child_ids);
        }

        for extra in &owned_child_shares {
            if let Some(removed_children) = self.remove_share_cache_with_children(extra, None, &[])
            {
                self.purge_inbox_chat_and_children(extra, &removed_children);
                let _ = self.inner.share_removals.send(ShareRemovalEvent {
                    kind: "share_remove".into(),
                    org_id: self.active_org_id(),
                    chat_id: extra.clone(),
                    acl_version: None,
                    reason: Some("chat_deleted".into()),
                    child_chat_ids: removed_children,
                });
            }
        }

        if !is_child_of_owned && owned_child_shares.is_empty() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.inner.edge.is_none() || self.active_org_id().is_none() {
            return;
        }
        let org_sync = self.clone();
        let child_targets: Vec<String> = if is_child_of_owned {
            std::iter::once(chat_id.to_string())
                .chain(child_ids.iter().cloned())
                .collect()
        } else {
            Vec::new()
        };
        rt.spawn(async move {
            for target in child_targets {
                if let Err(err) = org_sync
                    .delete_share_child(&target, Some("chat_deleted"), true)
                    .await
                {
                    tracing::debug!(
                        child = %target,
                        error = %err,
                        "org share child delete on chat deletion failed"
                    );
                }
            }
            for extra in owned_child_shares {
                if let Err(err) = org_sync
                    .send_delete_share_http(&extra, Some("chat_deleted"), true, false)
                    .await
                {
                    tracing::debug!(
                        chat = %extra,
                        error = %err,
                        "org descendant share delete on chat deletion failed"
                    );
                }
            }
        });
    }

    pub fn reconcile_with_workspace(&self) {
        let shares = self.shares_snapshot();
        self.reconcile_owned_shares_with_workspace(&shares);
    }

    fn reconcile_owned_shares_with_workspace(&self, shares: &[ShareSummary]) {
        let Some(ws) = lock(&self.inner.workspace).clone() else {
            return;
        };
        let all_chats = ws.read_chats().unwrap_or_default();
        for share in shares {
            if share.role != ShareRole::Owner {
                continue;
            }
            if ws.chat_deleted(&share.chat_id) {
                let mut child_ids: Vec<String> = Vec::new();
                let mut seen: HashSet<&str> = HashSet::from([share.chat_id.as_str()]);
                let mut frontier: Vec<&str> = vec![share.chat_id.as_str()];
                while let Some(parent) = frontier.pop() {
                    for chat in &all_chats {
                        if chat.parent_chat_id.as_deref() == Some(parent)
                            && seen.insert(chat.id.as_str())
                        {
                            child_ids.push(chat.id.clone());
                            frontier.push(chat.id.as_str());
                        }
                    }
                }
                tracing::info!(
                    chat = %share.chat_id,
                    "reconciling deleted owned share after org snapshot"
                );
                self.delete_share_on_chat_delete(&share.chat_id, &child_ids);
                continue;
            }
            if let Ok(Some(chat)) = ws.chat(&share.chat_id)
                && chat.archived != share.archived
            {
                tracing::info!(
                    chat = %share.chat_id,
                    archived = chat.archived,
                    "reconciling archived state for owned share after org snapshot"
                );
                self.sync_share_archived(&share.chat_id, chat.archived);
            }
        }
    }

    pub fn sync_share_title(&self, chat_id: &str, title: &str) {
        let trimmed = title.trim();
        if chat_id.is_empty() || trimmed.is_empty() {
            return;
        }
        let Some(share) = self.direct_share_for(chat_id) else {
            return;
        };
        if share.role != ShareRole::Owner {
            return;
        }
        let normalized = truncate_utf16(trimmed, 512);
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.inner.edge.is_none() || self.active_org_id().is_none() {
            return;
        }
        let should_spawn = {
            let mut pending = lock(&self.inner.title_sync_pending);
            let already_running = pending.contains_key(chat_id);
            if !already_running && share.title.trim() == normalized {
                return;
            }
            pending.insert(chat_id.to_string(), normalized);
            !already_running
        };
        if !should_spawn {
            return;
        }
        let org_sync = self.clone();
        let chat = chat_id.to_string();
        rt.spawn(async move {
            loop {
                if org_sync.inner.shutdown.is_cancelled() {
                    lock(&org_sync.inner.title_sync_pending).remove(&chat);
                    return;
                }
                let next_title = lock(&org_sync.inner.title_sync_pending).get(&chat).cloned();
                let Some(next_title) = next_title else {
                    return;
                };
                if let Err(err) = org_sync
                    .update_share(&chat, serde_json::json!({ "title": next_title }))
                    .await
                {
                    tracing::debug!(
                        chat = %chat,
                        error = %err,
                        "org share title sync failed"
                    );
                }
                let mut pending = lock(&org_sync.inner.title_sync_pending);
                if pending.get(&chat).map(String::as_str) == Some(next_title.as_str()) {
                    pending.remove(&chat);
                    return;
                }
            }
        });
    }

    pub fn sync_share_owner_driven_reason(&self, chat_id: &str, reason: Option<String>) {
        if chat_id.is_empty() || self.inner.device_id.is_empty() {
            return;
        }
        let Some(share) = self.direct_share_for(chat_id) else {
            return;
        };
        if share.role != ShareRole::Owner {
            return;
        }
        if share.host_kind == SessionHostKind::OrgCloud
            || cielon_proto::is_org_cloud_device(&share.host_device_id)
        {
            return;
        }
        let is_local_host = share.host_device_id == self.inner.device_id;
        let is_personal_cloud = share.host_kind == SessionHostKind::PersonalCloud
            || cielon_proto::is_cloud_device(&share.host_device_id, "");
        if !is_local_host && !is_personal_cloud {
            return;
        }
        let normalized = reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.inner.edge.is_none() || self.active_org_id().is_none() {
            return;
        }
        let should_spawn = {
            let mut pending = lock(&self.inner.owner_driven_sync_pending);
            let already_running = pending.contains_key(chat_id);
            if !already_running && share.owner_driven_reason == normalized {
                return;
            }
            pending.insert(chat_id.to_string(), normalized);
            !already_running
        };
        if !should_spawn {
            return;
        }
        let org_sync = self.clone();
        let chat = chat_id.to_string();
        rt.spawn(async move {
            loop {
                if org_sync.inner.shutdown.is_cancelled() {
                    lock(&org_sync.inner.owner_driven_sync_pending).remove(&chat);
                    return;
                }
                let next_reason = lock(&org_sync.inner.owner_driven_sync_pending)
                    .get(&chat)
                    .cloned();
                let Some(next_reason) = next_reason else {
                    return;
                };
                let value = match next_reason.as_deref() {
                    Some(r) => serde_json::Value::String(r.to_owned()),
                    None => serde_json::Value::Null,
                };
                if let Err(err) = org_sync
                    .update_share(&chat, serde_json::json!({ "ownerDrivenReason": value }))
                    .await
                {
                    tracing::debug!(
                        chat = %chat,
                        error = %err,
                        "org share ownerDrivenReason sync failed"
                    );
                }
                let mut pending = lock(&org_sync.inner.owner_driven_sync_pending);
                if pending.get(&chat) == Some(&next_reason) {
                    pending.remove(&chat);
                    return;
                }
            }
        });
    }

    pub fn register_share_child(
        &self,
        child_chat_id: &str,
        parent_chat_id: &str,
        root_chat_id: Option<&str>,
    ) {
        if child_chat_id.is_empty() || parent_chat_id.is_empty() || child_chat_id == parent_chat_id
        {
            return;
        }
        let parent_share = self
            .share_for(parent_chat_id)
            .or_else(|| root_chat_id.and_then(|root| self.share_for(root)));
        let Some(parent_share) = parent_share else {
            return;
        };
        let resolved_root = root_chat_id
            .filter(|id| !id.is_empty())
            .unwrap_or(&parent_share.root_chat_id)
            .to_string();
        let resolved_root = if resolved_root.is_empty() {
            parent_share.chat_id.clone()
        } else {
            resolved_root
        };
        lock(&self.inner.children).insert(child_chat_id.to_string(), resolved_root.clone());

        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self.inner.edge.is_none() || self.active_org_id().is_none() {
            return;
        }
        let org_sync = self.clone();
        let child = child_chat_id.to_string();
        let parent = parent_chat_id.to_string();
        rt.spawn(async move {
            if let Err(err) = org_sync
                .post_share_child(&child, &parent, Some(&resolved_root))
                .await
            {
                tracing::debug!(
                    child = %child,
                    parent = %parent,
                    error = %err,
                    "org share child registration failed"
                );
            }
        });
    }

    pub async fn post_share_child(
        &self,
        child_chat_id: &str,
        parent_chat_id: &str,
        root_chat_id: Option<&str>,
    ) -> Result<(), EngineError> {
        let org_id = self.require_org_id()?;
        let path = format!("/org/{org_id}/shares/children");
        let mut body = serde_json::json!({
            "childChatId": child_chat_id,
            "parentChatId": parent_chat_id,
        });
        if let Some(root) = root_chat_id.filter(|r| !r.is_empty()) {
            body["rootChatId"] = serde_json::Value::String(root.to_string());
        }
        let res = self.http_send(reqwest::Method::POST, &path, Some(body)).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        Ok(())
    }

    pub async fn list_shares(&self) -> Result<Vec<ShareSummary>, EngineError> {
        #[derive(serde::Deserialize)]
        struct Resp {
            #[serde(default)]
            shares: Vec<ShareSummary>,
        }
        let org_id = self.require_org_id()?;
        let path = format!("/org/{org_id}/shares");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed shares response: {}", describe_http_error(e)))
        })?;
        self.replace_shares_cache(resp.shares.clone());
        Ok(self.shares_snapshot())
    }

    pub async fn get_share(&self, chat_id: &str) -> Result<Option<ShareSummary>, EngineError> {
        #[derive(serde::Deserialize)]
        struct Resp {
            share: Option<ShareSummary>,
        }
        let org_id = self.require_org_id()?;
        let path = format!("/org/{org_id}/shares/{chat_id}");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            self.remove_share_cache(chat_id, None);
            return Ok(None);
        }
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let body: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed share response: {}", describe_http_error(e)))
        })?;
        let share = if body.get("share").is_some() {
            serde_json::from_value::<Resp>(body)
                .map_err(|e| EngineError::Other(format!("malformed share response: {e}")))?
                .share
        } else {
            serde_json::from_value::<ShareSummary>(body).ok()
        };
        if let Some(mut s) = share {
            let uid = self.current_user_id();
            normalize_share(&mut s, uid.as_deref());
            self.upsert_share_cache(s.clone());
            Ok(Some(s))
        } else {
            Ok(None)
        }
    }

    pub async fn update_share(
        &self,
        chat_id: &str,
        mut body: serde_json::Value,
    ) -> Result<ShareSummary, EngineError> {
        #[derive(serde::Deserialize)]
        struct Resp {
            share: ShareSummary,
        }
        if let Some(obj) = body.as_object_mut()
            && !obj.contains_key("supportsControlGrants")
        {
            let requested_host = obj
                .get("hostDeviceId")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let existing_host = self
                .share_for(chat_id)
                .map(|s| s.host_device_id)
                .filter(|s| !s.is_empty());
            let target_host = requested_host.or(existing_host.as_deref());
            // Only advertise control-grant support automatically when THIS engine is
            // the target host device; never stamp it onto an unverified remote host.
            if target_host
                .is_some_and(|h| !self.inner.device_id.is_empty() && h == self.inner.device_id)
            {
                obj.insert(
                    "supportsControlGrants".to_string(),
                    serde_json::Value::Bool(true),
                );
            }
        }
        let org_id = self.require_org_id()?;
        let path = format!("/org/{org_id}/shares/{chat_id}");
        let res = self
            .http_send(reqwest::Method::PUT, &path, Some(body))
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let val: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed share response: {}", describe_http_error(e)))
        })?;
        let mut share = if val.get("share").is_some() {
            serde_json::from_value::<Resp>(val)
                .map_err(|e| EngineError::Other(format!("malformed share response: {e}")))?
                .share
        } else {
            serde_json::from_value::<ShareSummary>(val)
                .map_err(|e| EngineError::Other(format!("malformed share response: {e}")))?
        };
        let uid = self.current_user_id();
        normalize_share(&mut share, uid.as_deref());
        self.upsert_share_cache(share.clone());
        Ok(share)
    }

    pub async fn delete_share(&self, chat_id: &str) -> Result<(), EngineError> {
        self.delete_share_with_reason(chat_id, None, false).await
    }

    pub async fn delete_share_with_reason(
        &self,
        chat_id: &str,
        reason: Option<&str>,
        purge_room: bool,
    ) -> Result<(), EngineError> {
        self.send_delete_share_http(chat_id, reason, purge_room, true)
            .await
    }

    async fn send_delete_share_http(
        &self,
        chat_id: &str,
        reason: Option<&str>,
        purge_room: bool,
        emit_event: bool,
    ) -> Result<(), EngineError> {
        let org_id = self.require_org_id()?;
        let mut qs = Vec::new();
        if let Some(r) = reason.map(str::trim).filter(|s| !s.is_empty()) {
            qs.push(format!("reason={}", percent_encode_component(r)));
        }
        if purge_room {
            qs.push("purgeRoom=1".to_string());
        }
        let path = if qs.is_empty() {
            format!("/org/{org_id}/shares/{}", percent_encode_component(chat_id))
        } else {
            format!(
                "/org/{org_id}/shares/{}?{}",
                percent_encode_component(chat_id),
                qs.join("&")
            )
        };
        let res = self.http_send(reqwest::Method::DELETE, &path, None).await?;
        if res.status() != reqwest::StatusCode::NOT_FOUND && !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let body = res.json::<serde_json::Value>().await.ok();
        let acl_version = body
            .as_ref()
            .and_then(|v| v.get("aclVersion").and_then(|ver| ver.as_u64()));
        let child_chat_ids: Vec<String> = body
            .as_ref()
            .and_then(|v| v.get("childChatIds"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(all_children) =
            self.remove_share_cache_with_children(chat_id, acl_version, &child_chat_ids)
        {
            self.purge_inbox_chat_and_children(chat_id, &all_children);
            if emit_event {
                let _ = self.inner.share_removals.send(ShareRemovalEvent {
                    kind: "share_remove".into(),
                    org_id: Some(org_id),
                    chat_id: chat_id.to_string(),
                    acl_version,
                    reason: Some(
                        reason
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("unshared")
                            .to_string(),
                    ),
                    child_chat_ids: all_children,
                });
            }
        }
        Ok(())
    }

    pub async fn delete_share_child(
        &self,
        child_chat_id: &str,
        reason: Option<&str>,
        purge_room: bool,
    ) -> Result<(), EngineError> {
        let org_id = self.require_org_id()?;
        let mut qs = Vec::new();
        if let Some(r) = reason.map(str::trim).filter(|s| !s.is_empty()) {
            qs.push(format!("reason={}", percent_encode_component(r)));
        }
        if purge_room {
            qs.push("purgeRoom=1".to_string());
        }
        let path = if qs.is_empty() {
            format!(
                "/org/{org_id}/shares/children/{}",
                percent_encode_component(child_chat_id)
            )
        } else {
            format!(
                "/org/{org_id}/shares/children/{}?{}",
                percent_encode_component(child_chat_id),
                qs.join("&")
            )
        };
        let res = self.http_send(reqwest::Method::DELETE, &path, None).await?;
        if res.status() != reqwest::StatusCode::NOT_FOUND && !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        lock(&self.inner.children).remove(child_chat_id);
        lock(&self.inner.control_grants_cache).remove(child_chat_id);
        self.purge_inbox_chat_and_children(child_chat_id, &[]);
        Ok(())
    }

    pub async fn add_member(
        &self,
        chat_id: &str,
        user_id: &str,
        role: ShareRole,
        confirm_local_driver: bool,
    ) -> Result<ShareSummary, EngineError> {
        #[derive(serde::Deserialize)]
        struct Resp {
            share: ShareSummary,
        }
        let org_id = self.require_org_id()?;
        let path = format!("/org/{org_id}/shares/{chat_id}/members");
        let res = self
            .http_send(
                reqwest::Method::POST,
                &path,
                Some(serde_json::json!({ "userId": user_id, "role": role, "confirmLocalDriver": confirm_local_driver })),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let val: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed member response: {}", describe_http_error(e)))
        })?;
        let mut share = if val.get("share").is_some() {
            serde_json::from_value::<Resp>(val)
                .map_err(|e| EngineError::Other(format!("malformed member response: {e}")))?
                .share
        } else {
            serde_json::from_value::<ShareSummary>(val)
                .map_err(|e| EngineError::Other(format!("malformed member response: {e}")))?
        };
        let uid = self.current_user_id();
        normalize_share(&mut share, uid.as_deref());
        self.upsert_share_cache(share.clone());
        Ok(share)
    }

    pub async fn remove_member(
        &self,
        chat_id: &str,
        member_user_id: &str,
    ) -> Result<Option<ShareSummary>, EngineError> {
        let org_id = self.require_org_id()?;
        let path = format!("/org/{org_id}/shares/{chat_id}/members/{member_user_id}");
        let res = self.http_send(reqwest::Method::DELETE, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let val: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed member response: {}", describe_http_error(e)))
        })?;
        if let Some(share_val) = val.get("share") {
            let mut share: ShareSummary = serde_json::from_value(share_val.clone())
                .map_err(|e| EngineError::Other(format!("malformed share response: {e}")))?;
            let uid = self.current_user_id();
            normalize_share(&mut share, uid.as_deref());
            self.upsert_share_cache(share.clone());
            return Ok(Some(share));
        }
        if let Ok(Some(share)) = self.get_share(chat_id).await {
            return Ok(Some(share));
        }
        if let Some(mut cached) = self.share_for(chat_id) {
            cached.members.retain(|m| m.user_id != member_user_id);
            self.upsert_share_cache(cached.clone());
            return Ok(Some(cached));
        }
        Ok(None)
    }

    pub async fn fetch_comments(
        &self,
        chat_id: &str,
        after_seq: u64,
    ) -> Result<(u64, Vec<cielon_proto::SessionComment>), EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            #[serde(default)]
            comments: Vec<cielon_proto::SessionComment>,
            #[serde(default)]
            head_seq: u64,
        }
        let path = format!("/chat2/{chat_id}/comments?afterSeq={after_seq}");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed comments response: {}", describe_http_error(e)))
        })?;
        Ok((resp.head_seq, resp.comments))
    }

    pub async fn post_comment(
        &self,
        chat_id: &str,
        body: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        anchor: Option<&cielon_proto::CommentAnchor>,
        request_review: bool,
        reviewers: Option<&[String]>,
    ) -> Result<cielon_proto::SessionComment, EngineError> {
        let mut payload = serde_json::json!({
            "body": body,
            "mentions": mentions,
        });
        if let Some(reply) = reply_to_message_id {
            payload["replyToMessageId"] = serde_json::Value::String(reply.to_string());
        }
        if let Some(anchor) = anchor {
            payload["anchor"] = serde_json::to_value(anchor)
                .map_err(|e| EngineError::Other(format!("invalid comment anchor: {e}")))?;
        }
        if request_review {
            payload["requestReview"] = serde_json::Value::Bool(true);
            if let Some(reviewers) = reviewers {
                payload["reviewers"] = serde_json::json!(reviewers);
            }
        }
        let path = format!("/chat2/{chat_id}/comments");
        let res = self
            .http_send(reqwest::Method::POST, &path, Some(payload))
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let comment = decode_comment_response(res).await?;
        let _ = self
            .inner
            .comment_updates
            .send((chat_id.to_string(), comment.clone()));
        Ok(comment)
    }

    pub async fn edit_comment(
        &self,
        chat_id: &str,
        comment_id: &str,
        body: &str,
    ) -> Result<cielon_proto::SessionComment, EngineError> {
        let path = format!("/chat2/{chat_id}/comments/{comment_id}");
        let res = self
            .http_send(
                reqwest::Method::PATCH,
                &path,
                Some(serde_json::json!({ "body": body })),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let comment = decode_comment_response(res).await?;
        let _ = self
            .inner
            .comment_updates
            .send((chat_id.to_string(), comment.clone()));
        Ok(comment)
    }

    pub async fn resolve_comment(
        &self,
        chat_id: &str,
        comment_id: &str,
        resolved: bool,
    ) -> Result<cielon_proto::SessionComment, EngineError> {
        let path = format!("/chat2/{chat_id}/comments/{comment_id}");
        let res = self
            .http_send(
                reqwest::Method::PATCH,
                &path,
                Some(serde_json::json!({ "resolved": resolved })),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let comment = decode_comment_response(res).await?;
        let _ = self
            .inner
            .comment_updates
            .send((chat_id.to_string(), comment.clone()));
        Ok(comment)
    }

    pub async fn link_comment_review(
        &self,
        chat_id: &str,
        comment_id: &str,
        request_message_id: Option<&str>,
        result_message_id: Option<&str>,
        expected_request_message_id: Option<&str>,
        previous_request_message_id: Option<Option<&str>>,
    ) -> Result<cielon_proto::SessionComment, EngineError> {
        let mut review = serde_json::Map::new();
        if let Some(req) = request_message_id {
            review.insert(
                "requestMessageId".into(),
                serde_json::Value::String(req.to_string()),
            );
        }
        if let Some(res_id) = result_message_id {
            review.insert(
                "resultMessageId".into(),
                serde_json::Value::String(res_id.to_string()),
            );
        }
        if let Some(expected_req) = expected_request_message_id {
            review.insert(
                "expectedRequestMessageId".into(),
                serde_json::Value::String(expected_req.to_string()),
            );
        }
        if let Some(prev_req) = previous_request_message_id {
            review.insert(
                "previousRequestMessageId".into(),
                match prev_req {
                    Some(id) if !id.is_empty() => serde_json::Value::String(id.to_string()),
                    _ => serde_json::Value::Null,
                },
            );
        }
        let path = format!("/chat2/{chat_id}/comments/{comment_id}");
        let res = self
            .http_send(
                reqwest::Method::PATCH,
                &path,
                Some(serde_json::json!({ "review": serde_json::Value::Object(review) })),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let comment = decode_comment_response(res).await?;
        let _ = self
            .inner
            .comment_updates
            .send((chat_id.to_string(), comment.clone()));
        Ok(comment)
    }

    pub async fn request_comment_review(
        &self,
        chat_id: &str,
        comment_id: &str,
        reviewers: Option<&[String]>,
    ) -> Result<serde_json::Value, EngineError> {
        let mut body = serde_json::Map::new();
        if let Some(list) = reviewers {
            body.insert("reviewers".into(), serde_json::json!(list));
        }
        let path = format!("/chat2/{chat_id}/comments/{comment_id}/request-review");
        let res = self
            .http_send(reqwest::Method::POST, &path, Some(serde_json::Value::Object(body)))
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        res.json::<serde_json::Value>().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed request-review response: {}",
                describe_http_error(e)
            ))
        })
    }

    pub async fn list_notifications(
        &self,
        limit: u32,
        before_created_at: Option<i64>,
        before_id: Option<&str>,
        unread_only: bool,
        kind: Option<&str>,
    ) -> Result<InboxNotificationsPage, EngineError> {
        let org_id = self
            .active_org_id()
            .ok_or_else(|| EngineError::PermissionDenied("no active organization".into()))?;
        let req_user = self.current_user_id();
        let req_sync_seq = self.inner.inbox_feed_tx.borrow().sync_seq;
        let mut qs = vec![format!("limit={}", limit.clamp(1, 100))];
        if let Some(ts) = before_created_at {
            qs.push(format!("beforeCreatedAt={ts}"));
        }
        if let Some(id) = before_id.filter(|s| !s.is_empty()) {
            qs.push(format!("beforeId={}", percent_encode_component(id)));
        }
        if unread_only {
            qs.push("unreadOnly=1".into());
        }
        if let Some(k) = kind.filter(|s| !s.is_empty()) {
            qs.push(format!("kind={}", percent_encode_component(k)));
        }
        let path = format!("/org/{org_id}/notifications?{}", qs.join("&"));
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let page: InboxNotificationsPage = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed notifications response: {}",
                describe_http_error(e)
            ))
        })?;
        if self.same_org_user_scope(&org_id, req_user.as_deref()) {
            if before_created_at.is_none() && before_id.is_none() && !unread_only && kind.is_none() {
                let _guard = lock(&self.inner.feed_lock);
                self.inner.inbox_feed_tx.send_if_modified(|feed| {
                    if feed.org_id.as_deref() != Some(org_id.as_str())
                        || feed.sync_seq != req_sync_seq
                    {
                        return false;
                    }
                    let changed = feed.unread_count != page.unread_count
                        || feed.notifications != page.notifications;
                    feed.unread_count = page.unread_count;
                    feed.notifications = page.notifications.clone();
                    changed
                });
            } else {
                let _guard = lock(&self.inner.feed_lock);
                self.inner.inbox_feed_tx.send_if_modified(|feed| {
                    if feed.org_id.as_deref() != Some(org_id.as_str())
                        || feed.sync_seq != req_sync_seq
                        || feed.unread_count == page.unread_count
                    {
                        return false;
                    }
                    feed.unread_count = page.unread_count;
                    true
                });
            }
        }
        Ok(page)
    }

    pub async fn mark_notification_read(&self, id: &str) -> Result<serde_json::Value, EngineError> {
        let org_id = self
            .active_org_id()
            .ok_or_else(|| EngineError::PermissionDenied("no active organization".into()))?;
        let req_user = self.current_user_id();
        let path = format!(
            "/org/{org_id}/notifications/{}/read",
            percent_encode_component(id)
        );
        let res = self
            .http_send(reqwest::Method::POST, &path, Some(serde_json::json!({})))
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let val: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed notification read response: {}",
                describe_http_error(e)
            ))
        })?;
        if self.same_org_user_scope(&org_id, req_user.as_deref())
            && let Some(unread_count) = val.get("unreadCount").and_then(|v| v.as_u64())
        {
            let read_at = val.get("readAt").and_then(|v| v.as_i64());
            self.apply_notifications_sync_scoped(
                Some(&org_id),
                NotificationsSyncEvent {
                    unread_count,
                    read_ids: vec![id.to_string()],
                    read_at,
                    ..NotificationsSyncEvent::default()
                },
            );
        }
        Ok(val)
    }

    pub async fn mark_all_notifications_read(
        &self,
        chat_id: Option<&str>,
        kind: Option<&str>,
        up_to_created_at: Option<i64>,
    ) -> Result<serde_json::Value, EngineError> {
        let org_id = self
            .active_org_id()
            .ok_or_else(|| EngineError::PermissionDenied("no active organization".into()))?;
        let req_user = self.current_user_id();
        let mut body = serde_json::Map::new();
        if let Some(cid) = chat_id.filter(|s| !s.is_empty()) {
            body.insert("chatId".into(), serde_json::Value::String(cid.to_string()));
        }
        if let Some(k) = kind.filter(|s| !s.is_empty()) {
            body.insert("kind".into(), serde_json::Value::String(k.to_string()));
        }
        if let Some(ts) = up_to_created_at {
            body.insert("upToCreatedAt".into(), serde_json::Value::from(ts));
        }
        let path = format!("/org/{org_id}/notifications/read-all");
        let res = self
            .http_send(
                reqwest::Method::POST,
                &path,
                Some(serde_json::Value::Object(body)),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let val: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed read-all response: {}",
                describe_http_error(e)
            ))
        })?;
        if self.same_org_user_scope(&org_id, req_user.as_deref())
            && let Some(unread_count) = val.get("unreadCount").and_then(|v| v.as_u64())
        {
            let read_at = val.get("readAt").and_then(|v| v.as_i64());
            self.apply_notifications_sync_scoped(
                Some(&org_id),
                NotificationsSyncEvent {
                    unread_count,
                    read_all: chat_id.is_none() && kind.is_none() && up_to_created_at.is_none(),
                    read_at,
                    chat_id: chat_id.map(str::to_string),
                    kind: kind.map(str::to_string),
                    up_to_created_at,
                    ..NotificationsSyncEvent::default()
                },
            );
        }
        Ok(val)
    }

    pub async fn list_chat_visits(&self) -> Result<Vec<ChatVisitCursor>, EngineError> {
        let org_id = self
            .active_org_id()
            .ok_or_else(|| EngineError::PermissionDenied("no active organization".into()))?;
        let req_user = self.current_user_id();
        let path = format!("/org/{org_id}/visits");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        #[derive(serde::Deserialize)]
        struct Resp {
            #[serde(default)]
            visits: Vec<ChatVisitCursor>,
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed visits response: {}", describe_http_error(e)))
        })?;
        if self.same_org_user_scope(&org_id, req_user.as_deref()) {
            for visit in &resp.visits {
                self.upsert_inbox_visit_scoped(Some(&org_id), visit.clone());
            }
        }
        Ok(resp.visits)
    }

    pub async fn record_chat_visit(
        &self,
        chat_id: &str,
        visited_at: Option<i64>,
        last_message_id: Option<&str>,
        last_comment_seq: u64,
        last_reaction_seq: u64,
    ) -> Result<ChatVisitCursor, EngineError> {
        let org_id = self
            .active_org_id()
            .ok_or_else(|| EngineError::PermissionDenied("no active organization".into()))?;
        let req_user = self.current_user_id();
        let mut body = serde_json::Map::new();
        if let Some(ts) = visited_at {
            body.insert("visitedAt".into(), serde_json::Value::from(ts));
        }
        if let Some(mid) = last_message_id.filter(|s| !s.is_empty()) {
            body.insert(
                "lastMessageId".into(),
                serde_json::Value::String(mid.to_string()),
            );
        }
        body.insert("lastCommentSeq".into(), serde_json::Value::from(last_comment_seq));
        body.insert("lastReactionSeq".into(), serde_json::Value::from(last_reaction_seq));
        let path = format!(
            "/org/{org_id}/visits/{}",
            percent_encode_component(chat_id)
        );
        let res = self
            .http_send(
                reqwest::Method::PUT,
                &path,
                Some(serde_json::Value::Object(body)),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        #[derive(serde::Deserialize)]
        struct Resp {
            visit: ChatVisitCursor,
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!("malformed visit response: {}", describe_http_error(e)))
        })?;
        if self.same_org_user_scope(&org_id, req_user.as_deref()) {
            self.upsert_inbox_visit_scoped(Some(&org_id), resp.visit.clone());
        }
        Ok(resp.visit)
    }

    fn same_org_user_scope(&self, expected_org: &str, expected_user: Option<&str>) -> bool {
        self.active_org_id().as_deref() == Some(expected_org)
            && self.current_user_id().as_deref() == expected_user
    }

    pub(crate) async fn notify_pending_decision(
        &self,
        chat_id: &str,
        decision_id: &str,
        decision_kind: &str,
        prompt_preview: Option<&str>,
        tool_name: Option<&str>,
    ) -> PendingDecisionDelivery {
        if self.inner.scope != WorkspaceScope::Synced {
            return PendingDecisionDelivery::Delivered;
        }
        let feed_ready = self.inner.shares_feed_tx.borrow().state == SubscriptionState::Ready;
        if self.share_for(chat_id).is_none() {
            return if feed_ready {
                PendingDecisionDelivery::Delivered
            } else {
                PendingDecisionDelivery::RetryOnReconnect
            };
        }
        let Some(org_id) = self.active_org_id() else {
            return if feed_ready {
                PendingDecisionDelivery::Delivered
            } else {
                PendingDecisionDelivery::RetryOnReconnect
            };
        };
        let mut body = serde_json::Map::new();
        body.insert(
            "decisionId".into(),
            serde_json::Value::String(decision_id.to_string()),
        );
        body.insert(
            "decisionKind".into(),
            serde_json::Value::String(decision_kind.to_string()),
        );
        if let Some(p) = prompt_preview.filter(|s| !s.is_empty()) {
            body.insert("promptPreview".into(), serde_json::Value::String(p.to_string()));
        }
        if let Some(t) = tool_name.filter(|s| !s.is_empty()) {
            body.insert("toolName".into(), serde_json::Value::String(t.to_string()));
        }
        let path = format!(
            "/org/{org_id}/shares/{}/pending-decision",
            percent_encode_component(chat_id)
        );
        match self
            .http_send(
                reqwest::Method::POST,
                &path,
                Some(serde_json::Value::Object(body)),
            )
            .await
        {
            Ok(res)
                if res.status().is_success()
                    || matches!(res.status().as_u16(), 400 | 403 | 404 | 410) =>
            {
                PendingDecisionDelivery::Delivered
            }
            _ => PendingDecisionDelivery::RetryOnReconnect,
        }
    }

    pub(crate) async fn clear_pending_decision(
        &self,
        chat_id: &str,
        decision_id: &str,
    ) -> PendingDecisionDelivery {
        if self.inner.scope != WorkspaceScope::Synced {
            return PendingDecisionDelivery::Delivered;
        }
        let feed_ready = self.inner.shares_feed_tx.borrow().state == SubscriptionState::Ready;
        if self.share_for(chat_id).is_none() {
            return if feed_ready {
                PendingDecisionDelivery::Delivered
            } else {
                PendingDecisionDelivery::RetryOnReconnect
            };
        }
        let Some(org_id) = self.active_org_id() else {
            return if feed_ready {
                PendingDecisionDelivery::Delivered
            } else {
                PendingDecisionDelivery::RetryOnReconnect
            };
        };
        let path = format!(
            "/org/{org_id}/shares/{}/pending-decision/{}",
            percent_encode_component(chat_id),
            percent_encode_component(decision_id)
        );
        match self.http_send(reqwest::Method::DELETE, &path, None).await {
            Ok(res)
                if res.status().is_success()
                    || matches!(res.status().as_u16(), 400 | 403 | 404 | 410) =>
            {
                PendingDecisionDelivery::Delivered
            }
            _ => PendingDecisionDelivery::RetryOnReconnect,
        }
    }

    pub async fn delete_comment(
        &self,
        chat_id: &str,
        comment_id: &str,
    ) -> Result<cielon_proto::SessionComment, EngineError> {
        let path = format!("/chat2/{chat_id}/comments/{comment_id}");
        let res = self
            .http_send(reqwest::Method::DELETE, &path, None)
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let comment = decode_comment_response(res).await?;
        let _ = self
            .inner
            .comment_updates
            .send((chat_id.to_string(), comment.clone()));
        Ok(comment)
    }

    pub async fn fetch_reactions(
        &self,
        chat_id: &str,
        after_seq: u64,
    ) -> Result<(u64, Vec<cielon_proto::MessageReaction>), EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            #[serde(default)]
            reactions: Vec<cielon_proto::MessageReaction>,
            #[serde(default)]
            head_seq: u64,
        }
        let path = format!("/chat2/{chat_id}/reactions?afterSeq={after_seq}");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed reactions response: {}",
                describe_http_error(e)
            ))
        })?;
        Ok((resp.head_seq, resp.reactions))
    }

    pub async fn add_reaction(
        &self,
        chat_id: &str,
        message_id: &str,
        emoji: &str,
    ) -> Result<Option<cielon_proto::MessageReaction>, EngineError> {
        let path = format!("/chat2/{chat_id}/reactions");
        let res = self
            .http_send(
                reqwest::Method::POST,
                &path,
                Some(serde_json::json!({
                    "messageId": message_id,
                    "emoji": emoji,
                })),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let reaction = decode_reaction_response(res).await?;
        if let Some(ref r) = reaction {
            let _ = self
                .inner
                .reaction_updates
                .send((chat_id.to_string(), r.clone()));
        }
        Ok(reaction)
    }

    pub async fn remove_reaction(
        &self,
        chat_id: &str,
        message_id: &str,
        emoji: &str,
    ) -> Result<Option<cielon_proto::MessageReaction>, EngineError> {
        let path = format!("/chat2/{chat_id}/reactions");
        let res = self
            .http_send(
                reqwest::Method::DELETE,
                &path,
                Some(serde_json::json!({
                    "messageId": message_id,
                    "emoji": emoji,
                })),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let reaction = decode_reaction_response(res).await?;
        if let Some(ref r) = reaction {
            let _ = self
                .inner
                .reaction_updates
                .send((chat_id.to_string(), r.clone()));
        }
        Ok(reaction)
    }

    pub async fn fetch_proposals(
        &self,
        chat_id: &str,
        after_seq: u64,
    ) -> Result<(u64, u64, Vec<cielon_proto::SessionProposal>), EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            #[serde(default)]
            proposals: Vec<cielon_proto::SessionProposal>,
            #[serde(default)]
            head_seq: u64,
            #[serde(default)]
            current_room_head_seq: u64,
        }
        let path = format!("/chat2/{chat_id}/proposals?afterSeq={after_seq}");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed proposals response: {}",
                describe_http_error(e)
            ))
        })?;
        Ok((resp.head_seq, resp.current_room_head_seq, resp.proposals))
    }

    pub async fn create_proposal(
        &self,
        chat_id: &str,
        body: serde_json::Value,
    ) -> Result<(cielon_proto::SessionProposal, bool, u64), EngineError> {
        let expected_org = self.active_org_id();
        let expected_user = self.current_user_id();
        let path = format!("/chat2/{chat_id}/proposals");
        let res = self
            .http_send(reqwest::Method::POST, &path, Some(body))
            .await?;
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                let room_head = val
                    .get("currentRoomHeadSeq")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if self.active_org_id() == expected_org
                    && self.current_user_id() == expected_user
                    && let Some(p_val) = val.get("proposal")
                    && let Ok(proposal) =
                        serde_json::from_value::<cielon_proto::SessionProposal>(p_val.clone())
                {
                    let _ = self.inner.proposal_updates.send((
                        chat_id.to_string(),
                        proposal,
                        room_head,
                    ));
                }
                let parsed_err = val
                    .get("error")
                    .or_else(|| val.get("message"))
                    .and_then(|m| m.as_str())
                    .map(ToOwned::to_owned);
                if status == reqwest::StatusCode::FORBIDDEN {
                    return Err(EngineError::PermissionDenied(
                        parsed_err.unwrap_or_else(|| "forbidden".to_string()),
                    ));
                }
                if let Some(err) = parsed_err {
                    return Err(EngineError::Other(err));
                }
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(EngineError::PermissionDenied("forbidden".to_string()));
            }
            let detail = if text.trim().is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                text
            };
            return Err(EngineError::Other(detail));
        }
        let (proposal, duplicate, current_room_head_seq) =
            decode_proposal_create_response(res).await?;
        if self.active_org_id() == expected_org && self.current_user_id() == expected_user {
            let _ = self.inner.proposal_updates.send((
                chat_id.to_string(),
                proposal.clone(),
                current_room_head_seq,
            ));
        }
        Ok((proposal, duplicate, current_room_head_seq))
    }

    pub async fn update_proposal(
        &self,
        chat_id: &str,
        proposal_id: &str,
        body: serde_json::Value,
    ) -> Result<(cielon_proto::SessionProposal, bool, bool, u64), EngineError> {
        let expected_org = self.active_org_id();
        let expected_user = self.current_user_id();
        let path = format!("/chat2/{chat_id}/proposals/{proposal_id}");
        let res = self
            .http_send(reqwest::Method::PATCH, &path, Some(body))
            .await?;
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                let room_head = val
                    .get("currentRoomHeadSeq")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if self.active_org_id() == expected_org
                    && self.current_user_id() == expected_user
                    && let Some(p_val) = val.get("proposal")
                    && let Ok(proposal) =
                        serde_json::from_value::<cielon_proto::SessionProposal>(p_val.clone())
                {
                    let _ = self.inner.proposal_updates.send((
                        chat_id.to_string(),
                        proposal,
                        room_head,
                    ));
                }
                let parsed_err = val
                    .get("error")
                    .or_else(|| val.get("message"))
                    .and_then(|m| m.as_str())
                    .map(ToOwned::to_owned);
                if status == reqwest::StatusCode::FORBIDDEN {
                    return Err(EngineError::PermissionDenied(
                        parsed_err.unwrap_or_else(|| "forbidden".to_string()),
                    ));
                }
                if let Some(err) = parsed_err {
                    return Err(EngineError::Other(err));
                }
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(EngineError::PermissionDenied("forbidden".to_string()));
            }
            let detail = if text.trim().is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                text
            };
            return Err(EngineError::Other(detail));
        }
        let (proposal, changed, idempotent, current_room_head_seq) =
            decode_proposal_update_response(res).await?;
        if self.active_org_id() == expected_org && self.current_user_id() == expected_user {
            let _ = self.inner.proposal_updates.send((
                chat_id.to_string(),
                proposal.clone(),
                current_room_head_seq,
            ));
        }
        Ok((proposal, changed, idempotent, current_room_head_seq))
    }

    pub async fn fetch_control_grants(
        &self,
        chat_id: &str,
        after_seq: u64,
    ) -> Result<
        (
            u64,
            Option<cielon_proto::ControlGrant>,
            bool,
            Vec<cielon_proto::ControlGrant>,
        ),
        EngineError,
    > {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            #[serde(default)]
            grants: Vec<cielon_proto::ControlGrant>,
            #[serde(default)]
            head_seq: u64,
            #[serde(default)]
            active_grant: Option<cielon_proto::ControlGrant>,
            #[serde(default)]
            supports_control_grants: bool,
        }
        let expected_org = self.active_org_id();
        let expected_user = self.current_user_id();
        let path = format!("/chat2/{chat_id}/control-grants?afterSeq={after_seq}");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed control grants response: {}",
                describe_http_error(e)
            ))
        })?;
        if self.active_org_id() == expected_org && self.current_user_id() == expected_user {
            for grant in &resp.grants {
                self.record_control_grant_update(chat_id, grant.clone());
            }
        }
        Ok((
            resp.head_seq,
            resp.active_grant,
            resp.supports_control_grants,
            resp.grants,
        ))
    }

    pub async fn request_chat_control(
        &self,
        chat_id: &str,
        body: serde_json::Value,
    ) -> Result<(cielon_proto::ControlGrant, bool), EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            grant: cielon_proto::ControlGrant,
            #[serde(default)]
            idempotent: bool,
        }
        let expected_org = self.active_org_id();
        let expected_user = self.current_user_id();
        let path = format!("/chat2/{chat_id}/control-grants");
        let res = self
            .http_send(reqwest::Method::POST, &path, Some(body))
            .await?;
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                if self.active_org_id() == expected_org
                    && self.current_user_id() == expected_user
                    && let Some(g_val) = val.get("grant")
                    && let Ok(grant) =
                        serde_json::from_value::<cielon_proto::ControlGrant>(g_val.clone())
                {
                    self.record_control_grant_update(chat_id, grant);
                }
                let parsed_err = val
                    .get("error")
                    .or_else(|| val.get("message"))
                    .and_then(|m| m.as_str())
                    .map(ToOwned::to_owned);
                if status == reqwest::StatusCode::FORBIDDEN {
                    return Err(EngineError::PermissionDenied(
                        parsed_err.unwrap_or_else(|| "forbidden".to_string()),
                    ));
                }
                if let Some(err) = parsed_err {
                    return Err(EngineError::Other(err));
                }
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(EngineError::PermissionDenied("forbidden".to_string()));
            }
            let detail = if text.trim().is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                text
            };
            return Err(EngineError::Other(detail));
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed control grant response: {}",
                describe_http_error(e)
            ))
        })?;
        if self.active_org_id() == expected_org && self.current_user_id() == expected_user {
            self.record_control_grant_update(chat_id, resp.grant.clone());
        }
        Ok((resp.grant, resp.idempotent))
    }

    pub async fn update_chat_control_grant(
        &self,
        chat_id: &str,
        grant_id: &str,
        body: serde_json::Value,
    ) -> Result<(cielon_proto::ControlGrant, bool, bool), EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            grant: cielon_proto::ControlGrant,
            #[serde(default)]
            changed: bool,
            #[serde(default)]
            idempotent: bool,
        }
        let expected_org = self.active_org_id();
        let expected_user = self.current_user_id();
        let path = format!("/chat2/{chat_id}/control-grants/{grant_id}");
        let res = self
            .http_send(reqwest::Method::PATCH, &path, Some(body))
            .await?;
        if !res.status().is_success() {
            let status = res.status();
            let text = res.text().await.unwrap_or_default();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                if self.active_org_id() == expected_org
                    && self.current_user_id() == expected_user
                    && let Some(g_val) = val.get("grant")
                    && let Ok(grant) =
                        serde_json::from_value::<cielon_proto::ControlGrant>(g_val.clone())
                {
                    self.record_control_grant_update(chat_id, grant);
                }
                let parsed_err = val
                    .get("error")
                    .or_else(|| val.get("message"))
                    .and_then(|m| m.as_str())
                    .map(ToOwned::to_owned);
                if status == reqwest::StatusCode::FORBIDDEN {
                    return Err(EngineError::PermissionDenied(
                        parsed_err.unwrap_or_else(|| "forbidden".to_string()),
                    ));
                }
                if let Some(err) = parsed_err {
                    return Err(EngineError::Other(err));
                }
            }
            if status == reqwest::StatusCode::FORBIDDEN {
                return Err(EngineError::PermissionDenied("forbidden".to_string()));
            }
            let detail = if text.trim().is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                text
            };
            return Err(EngineError::Other(detail));
        }
        let resp: Resp = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed control grant update response: {}",
                describe_http_error(e)
            ))
        })?;
        if self.active_org_id() == expected_org && self.current_user_id() == expected_user {
            self.record_control_grant_update(chat_id, resp.grant.clone());
        }
        Ok((resp.grant, resp.changed, resp.idempotent))
    }

    pub async fn authorize_command_dispatch(
        &self,
        chat_id: &str,
        user_id: &str,
        command_id: &str,
        phase: &str,
        command_kind: Option<cielon_proto::CommandAuthorKind>,
    ) -> Result<cielon_proto::ControlCommandAuthResult, EngineError> {
        let path = format!("/chat2/{chat_id}/control-grants/authorize-command");
        let mut body = serde_json::json!({
            "userId": user_id,
            "commandId": command_id,
            "phase": phase,
        });
        if let Some(kind) = command_kind {
            body["commandKind"] = serde_json::Value::String(kind.as_str().to_string());
        }
        let res = self
            .http_send(reqwest::Method::POST, &path, Some(body))
            .await?;
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        if let Ok(mut parsed) = serde_json::from_str::<cielon_proto::ControlCommandAuthResult>(&text)
        {
            if parsed.status_code == 0 {
                parsed.status_code = status.as_u16();
            }
            if let Some(ref grant) = parsed.grant {
                self.record_control_grant_update(chat_id, grant.clone());
            }
            return Ok(parsed);
        }
        if !status.is_success() {
            if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                return Err(EngineError::Other(format!(
                    "authorize_command_dispatch temporarily failed: HTTP {}",
                    status.as_u16()
                )));
            }
            return Err(EngineError::PermissionDenied(format!(
                "authorize_command_dispatch failed: HTTP {}",
                status.as_u16()
            )));
        }
        Err(EngineError::Other(
            "malformed authorize_command_dispatch response".to_string(),
        ))
    }

    pub async fn release_command_reservation(
        &self,
        chat_id: &str,
        user_id: &str,
        command_id: &str,
    ) {
        if !self.has_edge()
            || chat_id.trim().is_empty()
            || user_id.trim().is_empty()
            || command_id.trim().is_empty()
        {
            return;
        }
        let path = format!("/chat2/{chat_id}/control-grants/authorize-command");
        let body = serde_json::json!({
            "userId": user_id,
            "commandId": command_id,
            "phase": "release",
        });
        match tokio::time::timeout(
            std::time::Duration::from_secs(5),
            self.http_send(reqwest::Method::POST, &path, Some(body)),
        )
        .await
        {
            Ok(Ok(res)) if res.status().is_success() => {}
            Ok(Ok(res)) => {
                tracing::debug!(
                    chat = %chat_id,
                    command_id = %command_id,
                    status = res.status().as_u16(),
                    "best-effort release_command_reservation returned non-success"
                );
            }
            Ok(Err(err)) => {
                tracing::debug!(
                    chat = %chat_id,
                    command_id = %command_id,
                    error = %err,
                    "best-effort release_command_reservation failed"
                );
            }
            Err(_) => {
                tracing::debug!(
                    chat = %chat_id,
                    command_id = %command_id,
                    "best-effort release_command_reservation timed out"
                );
            }
        }
    }

    pub fn current_user_id(&self) -> Option<String> {
        lock(&self.inner.auth)
            .as_ref()
            .and_then(|auth| auth.user_id())
    }

    pub fn current_user_name(&self) -> Option<String> {
        lock(&self.inner.auth).as_ref().and_then(|auth| {
            auth.state().user().and_then(|u| {
                u.name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        let email = u.email.trim();
                        (!email.is_empty()).then(|| email.to_owned())
                    })
            })
        })
    }

    pub fn has_edge(&self) -> bool {
        self.inner.edge.is_some()
    }

    pub fn register_member_name(&self, user_id: &str, name: &str) {
        let uid = user_id.trim();
        let display = name.trim();
        if !uid.is_empty() && !display.is_empty() {
            lock(&self.inner.member_names).insert(uid.to_owned(), display.to_owned());
        }
    }

    pub fn cached_member_name(&self, user_id: &str) -> Option<String> {
        if self.current_user_id().as_deref() == Some(user_id)
            && let Some(name) = self.current_user_name()
        {
            return Some(name);
        }
        lock(&self.inner.member_names).get(user_id).cloned()
    }

    pub async fn resolve_member_name(&self, user_id: &str) -> Option<String> {
        if let Some(name) = self.cached_member_name(user_id) {
            return Some(name);
        }
        if !self.has_edge() {
            return None;
        }
        let Some(org_id) = self.active_org_id() else {
            return None;
        };
        let now = chrono::Utc::now().timestamp_millis();
        let should_fetch = !lock(&self.inner.members_fetched_at_ms)
            .is_some_and(|ts| now.saturating_sub(ts) < 30_000);
        if should_fetch {
            let path = format!("/auth/orgs/{org_id}/members");
            if let Ok(res) = self.http_send(reqwest::Method::GET, &path, None).await
                && res.status().is_success()
                && let Ok(val) = res.json::<serde_json::Value>().await
                && let Some(members) = val.get("members").and_then(|v| v.as_array())
                && self.active_org_id().as_deref() == Some(org_id.as_str())
            {
                let mut cache = lock(&self.inner.member_names);
                for member in members {
                    let uid = member
                        .get("userId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let name = member
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            member
                                .get("email")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        });
                    if let (Some(uid), Some(name)) = (uid, name) {
                        cache.insert(uid.to_owned(), name.to_owned());
                    }
                }
                drop(cache);
                *lock(&self.inner.members_fetched_at_ms) =
                    Some(chrono::Utc::now().timestamp_millis());
            }
        }
        self.cached_member_name(user_id)
    }

    pub async fn record_command_author(
        &self,
        chat_id: &str,
        command_id: &str,
        command_kind: Option<cielon_proto::CommandAuthorKind>,
    ) -> Result<cielon_proto::CommandAuthor, EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            #[serde(default)]
            author: Option<cielon_proto::CommandAuthor>,
            #[serde(default)]
            command_author: Option<cielon_proto::CommandAuthor>,
        }
        let path = format!("/chat2/{chat_id}/command-authors");
        let mut body = serde_json::json!({ "commandId": command_id });
        if let Some(kind) = command_kind {
            body["commandKind"] = serde_json::Value::String(kind.as_str().to_string());
        }
        let res = self
            .http_send(reqwest::Method::POST, &path, Some(body))
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let val: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed command author response: {}",
                describe_http_error(e)
            ))
        })?;
        if val.get("commandId").is_some() {
            serde_json::from_value(val)
                .map_err(|e| EngineError::Other(format!("malformed command author: {e}")))
        } else {
            let resp: Resp = serde_json::from_value(val)
                .map_err(|e| EngineError::Other(format!("malformed command author: {e}")))?;
            resp.author
                .or(resp.command_author)
                .ok_or_else(|| EngineError::Other("missing command author record".into()))
        }
    }

    /// Record @mention notifications for an inline human-only chat message.
    pub async fn notify_chat_mentions(
        &self,
        chat_id: &str,
        message_id: &str,
        mentions: &[String],
        body_preview: &str,
    ) -> Result<(), EngineError> {
        let path = format!("/chat2/{chat_id}/mentions");
        let res = self
            .http_send(
                reqwest::Method::POST,
                &path,
                Some(serde_json::json!({
                    "messageId": message_id,
                    "mentions": mentions,
                    "bodyPreview": body_preview,
                })),
            )
            .await?;
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        Ok(())
    }

    pub async fn fetch_command_author(
        &self,
        chat_id: &str,
        command_id: &str,
    ) -> Result<Option<cielon_proto::CommandAuthor>, EngineError> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Resp {
            #[serde(default)]
            author: Option<cielon_proto::CommandAuthor>,
            #[serde(default)]
            command_author: Option<cielon_proto::CommandAuthor>,
        }
        let path = format!("/chat2/{chat_id}/command-authors/{command_id}");
        let res = self.http_send(reqwest::Method::GET, &path, None).await?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !res.status().is_success() {
            return Err(http_status_to_engine_error(res).await);
        }
        let val: serde_json::Value = res.json().await.map_err(|e| {
            EngineError::Other(format!(
                "malformed command author response: {}",
                describe_http_error(e)
            ))
        })?;
        if val.is_null() {
            return Ok(None);
        }
        if val.get("commandId").is_some() {
            serde_json::from_value(val)
                .map(Some)
                .map_err(|e| EngineError::Other(format!("malformed command author: {e}")))
        } else {
            let resp: Resp = serde_json::from_value(val)
                .map_err(|e| EngineError::Other(format!("malformed command author: {e}")))?;
            Ok(resp.author.or(resp.command_author))
        }
    }

    pub fn active_org_id(&self) -> Option<String> {
        if let Some(auth) = lock(&self.inner.auth).clone()
            && let Some(org) = auth.state().org_id()
            && !org.trim().is_empty()
        {
            return Some(org.to_string());
        }
        lock(&self.inner.org_id)
            .clone()
            .filter(|o| !o.trim().is_empty())
            .or_else(|| {
                self.inner
                    .edge
                    .as_ref()
                    .and_then(|e| e.org_id.clone())
                    .filter(|o| !o.trim().is_empty())
            })
    }

    pub fn require_org_id(&self) -> Result<String, EngineError> {
        self.active_org_id()
            .ok_or_else(|| EngineError::Other("no active organization".into()))
    }

    pub fn auth(&self) -> Option<Auth> {
        lock(&self.inner.auth).clone()
    }

    pub fn edge_config(&self) -> Option<EdgeConfig> {
        self.inner.edge.clone()
    }

    fn forward_notifications(&self, notifications: Vec<OrgNotification>) {
        if notifications.is_empty() {
            return;
        }
        let unseen: Vec<OrgNotification> = {
            let mut seen = lock(&self.inner.seen_notifications);
            notifications
                .into_iter()
                .filter(|n| seen.insert_if_unseen(&n.id))
                .collect()
        };
        for notification in unseen {
            let _ = self.inner.notifications.send(notification);
        }
    }

    fn reset_share_versions_and_feed(
        &self,
        state: SubscriptionState,
        org_id: Option<String>,
        error: Option<String>,
    ) {
        lock(&self.inner.control_grants_cache).clear();
        self.set_feed_state(state, org_id, true, error);
    }

    fn merge_shares_snapshot_locked(&self, mut shares: Vec<ShareSummary>) -> Vec<ShareSummary> {
        let uid = self.current_user_id();
        for share in &mut shares {
            normalize_share(share, uid.as_deref());
        }
        let mut deduped: HashMap<String, ShareSummary> = HashMap::with_capacity(shares.len());
        for share in shares {
            match deduped.get(&share.chat_id) {
                Some(existing) if existing.acl_version > share.acl_version => {}
                _ => {
                    deduped.insert(share.chat_id.clone(), share);
                }
            }
        }
        let existing_map: HashMap<String, ShareSummary> = self
            .inner
            .shares_tx
            .borrow()
            .iter()
            .map(|s| (s.chat_id.clone(), s.clone()))
            .collect();
        let mut versions = lock(&self.inner.share_versions);
        let mut seen_in_snapshot = HashSet::with_capacity(deduped.len());
        let mut merged = Vec::with_capacity(deduped.len());
        for (chat_id, share) in deduped {
            seen_in_snapshot.insert(chat_id.clone());
            {
                let mut ever = lock(&self.inner.ever_shared_chats);
                ever.insert(chat_id.clone());
                if !share.root_chat_id.is_empty() {
                    ever.insert(share.root_chat_id.clone());
                }
            }
            match versions.get(&chat_id).copied() {
                Some(seen) if seen.removed && share.acl_version <= seen.max_acl_version => {
                    continue;
                }
                Some(seen) if !seen.removed && share.acl_version < seen.max_acl_version => {
                    if let Some(existing) = existing_map
                        .get(&chat_id)
                        .filter(|e| e.acl_version >= share.acl_version)
                    {
                        merged.push(existing.clone());
                        continue;
                    }
                    versions.insert(
                        chat_id,
                        ShareVersionState {
                            max_acl_version: share.acl_version,
                            removed: false,
                        },
                    );
                    merged.push(share);
                }
                _ => {
                    versions.insert(
                        chat_id,
                        ShareVersionState {
                            max_acl_version: share.acl_version,
                            removed: false,
                        },
                    );
                    merged.push(share);
                }
            }
        }
        for (chat_id, existing) in existing_map {
            if !seen_in_snapshot.contains(&chat_id) {
                {
                    let mut ever = lock(&self.inner.ever_shared_chats);
                    ever.insert(chat_id.clone());
                    if !existing.root_chat_id.is_empty() {
                        ever.insert(existing.root_chat_id.clone());
                    }
                }
                let max_acl_version = versions
                    .get(&chat_id)
                    .map_or(existing.acl_version, |v| v.max_acl_version.max(existing.acl_version));
                versions.insert(
                    chat_id,
                    ShareVersionState {
                        max_acl_version,
                        removed: true,
                    },
                );
            }
        }
        sort_shares(&mut merged);
        merged
    }

    fn update_feed_with_shares(
        &self,
        shares: Vec<ShareSummary>,
        state: SubscriptionState,
        org_id: Option<String>,
        error: Option<String>,
    ) {
        let merged = {
            let _guard = lock(&self.inner.feed_lock);
            let merged = self.merge_shares_snapshot_locked(shares);
            self.inner.shares_tx.send_replace(merged.clone());
            self.inner.shares_feed_tx.send_if_modified(|feed| {
                let next = SharesFeedSnapshot {
                    state,
                    org_id,
                    shares: merged.clone(),
                    error,
                };
                if *feed == next {
                    false
                } else {
                    *feed = next;
                    true
                }
            });
            if state == SubscriptionState::Ready {
                self.inner.ready_epoch_tx.send_modify(|n| *n = n.saturating_add(1));
            }
            merged
        };
        if state == SubscriptionState::Ready {
            self.reconcile_owned_shares_with_workspace(&merged);
        }
    }

    fn set_feed_state(
        &self,
        state: SubscriptionState,
        org_id: Option<String>,
        clear_shares: bool,
        error: Option<String>,
    ) {
        let _guard = lock(&self.inner.feed_lock);
        if clear_shares {
            lock(&self.inner.share_versions).clear();
            self.inner.shares_tx.send_replace(Vec::new());
        }
        self.inner.shares_feed_tx.send_if_modified(|feed| {
            let next = SharesFeedSnapshot {
                state,
                org_id: org_id.clone(),
                shares: if clear_shares {
                    Vec::new()
                } else {
                    feed.shares.clone()
                },
                error: error.clone(),
            };
            if *feed == next {
                false
            } else {
                *feed = next;
                true
            }
        });
        self.inner.inbox_feed_tx.send_if_modified(|feed| {
            let org_changed = feed.org_id != org_id;
            let clear = clear_shares || org_changed;
            let next = InboxFeedSnapshot {
                state,
                org_id: org_id.clone(),
                notifications: if clear {
                    Vec::new()
                } else {
                    feed.notifications.clone()
                },
                unread_count: if clear { 0 } else { feed.unread_count },
                visits: if clear {
                    Vec::new()
                } else {
                    feed.visits.clone()
                },
                sync_seq: if clear { feed.sync_seq.saturating_add(1) } else { feed.sync_seq },
                last_sync: if clear { None } else { feed.last_sync.clone() },
                error: error.clone(),
            };
            if *feed == next {
                false
            } else {
                *feed = next;
                true
            }
        });
        if state == SubscriptionState::Ready {
            self.inner.ready_epoch_tx.send_modify(|n| *n = n.saturating_add(1));
        }
    }

    fn apply_inbox_hello(
        &self,
        org_id: String,
        mut notifications: Vec<OrgNotification>,
        unread_count: u64,
        visits: Vec<ChatVisitCursor>,
    ) {
        notifications.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
        let _guard = lock(&self.inner.feed_lock);
        let next_seq = self.inner.inbox_feed_tx.borrow().sync_seq.saturating_add(1);
        self.inner.inbox_feed_tx.send_replace(InboxFeedSnapshot {
            state: SubscriptionState::Ready,
            org_id: Some(org_id),
            notifications,
            unread_count,
            visits,
            sync_seq: next_seq,
            last_sync: None,
            error: None,
        });
    }

    fn upsert_inbox_notification(&self, notification: OrgNotification) {
        let _guard = lock(&self.inner.feed_lock);
        self.inner.inbox_feed_tx.send_if_modified(|feed| {
            let was_unread = feed
                .notifications
                .iter()
                .find(|n| n.id == notification.id)
                .map(|n| n.read_at.is_none());
            let is_unread = notification.read_at.is_none();
            if let Some(slot) = feed
                .notifications
                .iter_mut()
                .find(|n| n.id == notification.id)
            {
                *slot = notification;
            } else {
                feed.notifications.push(notification);
            }
            feed.notifications
                .sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
            if was_unread.is_none() && is_unread {
                feed.unread_count = feed.unread_count.saturating_add(1);
            }
            feed.sync_seq = feed.sync_seq.saturating_add(1);
            feed.last_sync = None;
            true
        });
    }

    fn apply_notifications_sync(&self, sync: NotificationsSyncEvent) {
        self.apply_notifications_sync_scoped(None, sync);
    }

    fn apply_notifications_sync_scoped(
        &self,
        expected_org: Option<&str>,
        sync: NotificationsSyncEvent,
    ) {
        let _guard = lock(&self.inner.feed_lock);
        self.inner.inbox_feed_tx.send_if_modified(|feed| {
            if let Some(org) = expected_org
                && feed.org_id.as_deref() != Some(org)
            {
                return false;
            }
            let read_at = sync.read_at.or_else(|| Some(chrono::Utc::now().timestamp_millis()));
            feed.unread_count = sync.unread_count;
            if let Some(ref cleared_chat) = sync.cleared_chat_id {
                feed.notifications
                    .retain(|n| n.chat_id.as_deref() != Some(cleared_chat.as_str()));
                feed.visits.retain(|v| v.chat_id != *cleared_chat);
            }
            if !sync.cleared_ids.is_empty() {
                feed.notifications
                    .retain(|n| !sync.cleared_ids.iter().any(|id| id == &n.id));
            }
            if !sync.read_ids.is_empty() {
                for n in &mut feed.notifications {
                    if sync.read_ids.iter().any(|id| id == &n.id) && n.read_at.is_none() {
                        n.read_at = read_at;
                    }
                }
            }
            if sync.read_all
                || sync.chat_id.is_some()
                || sync.kind.is_some()
                || sync.up_to_created_at.is_some()
            {
                for n in &mut feed.notifications {
                    if n.read_at.is_some() {
                        continue;
                    }
                    if let Some(ref cid) = sync.chat_id
                        && n.chat_id.as_deref() != Some(cid.as_str())
                    {
                        continue;
                    }
                    if let Some(ref k) = sync.kind
                        && n.kind != *k
                    {
                        continue;
                    }
                    if let Some(ts) = sync.up_to_created_at
                        && n.created_at > ts
                    {
                        continue;
                    }
                    n.read_at = read_at;
                }
            }
            feed.sync_seq = feed.sync_seq.saturating_add(1);
            feed.last_sync = Some(sync);
            true
        });
    }

    #[cfg(test)]
    fn purge_inbox_chat(&self, chat_id: &str) {
        self.purge_inbox_chat_and_children(chat_id, &[]);
    }

    fn purge_inbox_chat_and_children(&self, chat_id: &str, child_ids: &[String]) {
        let mut targets: HashSet<String> = HashSet::with_capacity(1 + child_ids.len());
        targets.insert(chat_id.to_string());
        for child in child_ids {
            if !child.is_empty() {
                targets.insert(child.clone());
            }
        }
        {
            let children_map = lock(&self.inner.children);
            for (child, root) in children_map.iter() {
                if root == chat_id {
                    targets.insert(child.clone());
                }
            }
        }
        let _guard = lock(&self.inner.feed_lock);
        self.inner.inbox_feed_tx.send_if_modified(|feed| {
            let before_n = feed.notifications.len();
            let removed_unread = feed
                .notifications
                .iter()
                .filter(|n| {
                    n.chat_id
                        .as_deref()
                        .is_some_and(|cid| targets.contains(cid))
                        && n.read_at.is_none()
                })
                .count() as u64;
            feed.notifications.retain(|n| {
                !n.chat_id
                    .as_deref()
                    .is_some_and(|cid| targets.contains(cid))
            });
            let before_v = feed.visits.len();
            feed.visits.retain(|v| !targets.contains(&v.chat_id));
            let next_unread = feed.unread_count.saturating_sub(removed_unread);
            feed.unread_count = next_unread;
            feed.sync_seq = feed.sync_seq.saturating_add(1);
            feed.last_sync = Some(NotificationsSyncEvent {
                unread_count: next_unread,
                cleared_chat_id: Some(chat_id.to_string()),
                ..NotificationsSyncEvent::default()
            });
            feed.notifications.len() != before_n || feed.visits.len() != before_v || true
        });
    }

    fn upsert_inbox_visit(&self, visit: ChatVisitCursor) {
        self.upsert_inbox_visit_scoped(None, visit);
    }

    fn upsert_inbox_visit_scoped(&self, expected_org: Option<&str>, visit: ChatVisitCursor) {
        let _guard = lock(&self.inner.feed_lock);
        self.inner.inbox_feed_tx.send_if_modified(|feed| {
            if let Some(org) = expected_org
                && feed.org_id.as_deref() != Some(org)
            {
                return false;
            }
            if let Some(existing) = feed.visits.iter_mut().find(|v| v.chat_id == visit.chat_id) {
                let regressed = visit.last_comment_seq < existing.last_comment_seq
                    || visit.last_reaction_seq < existing.last_reaction_seq;
                let strictly_newer = visit.last_visited_at > existing.last_visited_at
                    || (visit.last_visited_at == existing.last_visited_at
                        && (visit.last_comment_seq > existing.last_comment_seq
                            || visit.last_reaction_seq > existing.last_reaction_seq));
                existing.last_visited_at = existing.last_visited_at.max(visit.last_visited_at);
                existing.last_comment_seq = existing.last_comment_seq.max(visit.last_comment_seq);
                existing.last_reaction_seq = existing.last_reaction_seq.max(visit.last_reaction_seq);
                existing.updated_at = existing.updated_at.max(visit.updated_at);
                if visit.last_message_id.is_some()
                    && !regressed
                    && (strictly_newer || existing.last_message_id.is_none())
                {
                    existing.last_message_id = visit.last_message_id;
                }
            } else {
                feed.visits.push(visit);
            }
            true
        });
    }

    fn replace_shares_cache(&self, shares: Vec<ShareSummary>) {
        let merged = {
            let _guard = lock(&self.inner.feed_lock);
            let merged = self.merge_shares_snapshot_locked(shares);
            self.inner.shares_tx.send_replace(merged.clone());
            self.inner.shares_feed_tx.send_if_modified(|feed| {
                if feed.shares == merged {
                    false
                } else {
                    feed.shares = merged.clone();
                    true
                }
            });
            merged
        };
        self.reconcile_owned_shares_with_workspace(&merged);
    }

    fn upsert_share_cache(&self, mut share: ShareSummary) {
        let uid = self.current_user_id();
        normalize_share(&mut share, uid.as_deref());
        {
            let mut ever = lock(&self.inner.ever_shared_chats);
            ever.insert(share.chat_id.clone());
            if !share.root_chat_id.is_empty() {
                ever.insert(share.root_chat_id.clone());
            }
        }
        let _guard = lock(&self.inner.feed_lock);
        {
            let mut versions = lock(&self.inner.share_versions);
            if let Some(&seen) = versions.get(&share.chat_id)
                && (share.acl_version < seen.max_acl_version
                    || (seen.removed && share.acl_version <= seen.max_acl_version))
            {
                return;
            }
            versions.insert(
                share.chat_id.clone(),
                ShareVersionState {
                    max_acl_version: share.acl_version,
                    removed: false,
                },
            );
        }
        let mut updated = Vec::new();
        self.inner.shares_tx.send_modify(|shares| {
            if let Some(pos) = shares.iter().position(|s| s.chat_id == share.chat_id) {
                shares[pos] = share;
            } else {
                shares.push(share);
            }
            sort_shares(shares);
            updated = shares.clone();
        });
        self.inner.shares_feed_tx.send_if_modified(|feed| {
            if feed.shares == updated {
                false
            } else {
                feed.shares = updated;
                true
            }
        });
        if self.inner.shares_feed_tx.borrow().state == SubscriptionState::Ready {
            self.inner.ready_epoch_tx.send_modify(|n| *n = n.saturating_add(1));
        }
    }

    fn remove_share_cache(&self, chat_id: &str, acl_version: Option<u64>) {
        self.remove_share_cache_with_children(chat_id, acl_version, &[]);
    }

    fn remove_share_cache_with_children(
        &self,
        chat_id: &str,
        acl_version: Option<u64>,
        child_chat_ids: &[String],
    ) -> Option<Vec<String>> {
        let mut all_children: Vec<String> = Vec::new();
        let mut seen_children: HashSet<String> = HashSet::new();
        for cid in child_chat_ids {
            if !cid.is_empty() && cid != chat_id && seen_children.insert(cid.clone()) {
                all_children.push(cid.clone());
            }
        }
        {
            let children_map = lock(&self.inner.children);
            for (child, root) in children_map.iter() {
                if root == chat_id && child != chat_id && seen_children.insert(child.clone()) {
                    all_children.push(child.clone());
                }
            }
        }
        {
            let mut ever = lock(&self.inner.ever_shared_chats);
            ever.insert(chat_id.to_string());
            for cid in &all_children {
                ever.insert(cid.clone());
            }
        }
        let _guard = lock(&self.inner.feed_lock);
        {
            let mut versions = lock(&self.inner.share_versions);
            let existing_max = versions.get(chat_id).map(|v| v.max_acl_version);
            if let Some(version) = acl_version {
                if existing_max.is_some_and(|max| version < max) {
                    return None;
                }
                versions.insert(
                    chat_id.to_string(),
                    ShareVersionState {
                        max_acl_version: version,
                        removed: true,
                    },
                );
            } else {
                versions.insert(
                    chat_id.to_string(),
                    ShareVersionState {
                        max_acl_version: existing_max.unwrap_or(0),
                        removed: true,
                    },
                );
            }
        }
        {
            let mut children_map = lock(&self.inner.children);
            children_map.retain(|child, root| {
                child != chat_id && root != chat_id && !seen_children.contains(child)
            });
        }
        {
            let mut grants = lock(&self.inner.control_grants_cache);
            grants.remove(chat_id);
            for cid in &all_children {
                grants.remove(cid);
            }
        }
        let mut updated = Vec::new();
        self.inner.shares_tx.send_modify(|shares| {
            shares.retain(|s| s.chat_id != chat_id && !seen_children.contains(&s.chat_id));
            updated = shares.clone();
        });
        self.inner.shares_feed_tx.send_if_modified(|feed| {
            if feed.shares == updated {
                false
            } else {
                feed.shares = updated;
                true
            }
        });
        if self.inner.shares_feed_tx.borrow().state == SubscriptionState::Ready {
            self.inner.ready_epoch_tx.send_modify(|n| *n = n.saturating_add(1));
        }
        Some(all_children)
    }

    pub(crate) async fn http_send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<reqwest::Response, EngineError> {
        let edge = self
            .inner
            .edge
            .as_ref()
            .ok_or_else(|| EngineError::Other("edge is not configured".into()))?;
        let url = format!("{}{}", edge.url.trim_end_matches('/'), path);
        let token = edge.bearer().await?;
        let mut req = self
            .inner
            .http
            .request(method.clone(), &url)
            .bearer_auth(token);
        if let Some(payload) = &body {
            req = req.json(payload);
        }
        let res = req.send().await.map_err(|e| {
            EngineError::Other(format!(
                "the edge is unreachable: {}",
                describe_http_error(e)
            ))
        })?;
        let auth = lock(&self.inner.auth).clone();
        if res.status() == reqwest::StatusCode::UNAUTHORIZED
            && let Some(auth) = auth
            && let Ok(fresh) = auth.force_refresh_access_token().await
        {
            let mut retry = self.inner.http.request(method, &url).bearer_auth(fresh);
            if let Some(payload) = &body {
                retry = retry.json(payload);
            }
            return retry.send().await.map_err(|e| {
                EngineError::Other(format!(
                    "the edge is unreachable: {}",
                    describe_http_error(e)
                ))
            });
        }
        Ok(res)
    }
}

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{byte:02X}");
            }
        }
    }
    out
}

async fn decode_comment_response(
    res: reqwest::Response,
) -> Result<cielon_proto::SessionComment, EngineError> {
    #[derive(serde::Deserialize)]
    struct Resp {
        comment: cielon_proto::SessionComment,
    }
    let val: serde_json::Value = res.json().await.map_err(|e| {
        EngineError::Other(format!(
            "malformed comment response: {}",
            describe_http_error(e)
        ))
    })?;
    if val.get("comment").is_some() {
        Ok(serde_json::from_value::<Resp>(val)
            .map_err(|e| EngineError::Other(format!("malformed comment response: {e}")))?
            .comment)
    } else {
        serde_json::from_value::<cielon_proto::SessionComment>(val)
            .map_err(|e| EngineError::Other(format!("malformed comment response: {e}")))
    }
}

async fn decode_reaction_response(
    res: reqwest::Response,
) -> Result<Option<cielon_proto::MessageReaction>, EngineError> {
    #[derive(serde::Deserialize)]
    struct Resp {
        #[serde(default)]
        reaction: Option<cielon_proto::MessageReaction>,
    }
    let val: serde_json::Value = res.json().await.map_err(|e| {
        EngineError::Other(format!(
            "malformed reaction response: {}",
            describe_http_error(e)
        ))
    })?;
    if val.get("reaction").is_some() {
        Ok(serde_json::from_value::<Resp>(val)
            .map_err(|e| EngineError::Other(format!("malformed reaction response: {e}")))?
            .reaction)
    } else if val.get("messageId").is_some() {
        Ok(Some(
            serde_json::from_value::<cielon_proto::MessageReaction>(val)
                .map_err(|e| EngineError::Other(format!("malformed reaction response: {e}")))?,
        ))
    } else {
        Ok(None)
    }
}

async fn decode_proposal_create_response(
    res: reqwest::Response,
) -> Result<(cielon_proto::SessionProposal, bool, u64), EngineError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Resp {
        proposal: cielon_proto::SessionProposal,
        #[serde(default)]
        duplicate: bool,
        #[serde(default)]
        current_room_head_seq: u64,
    }
    let resp: Resp = res.json().await.map_err(|e| {
        EngineError::Other(format!(
            "malformed proposal response: {}",
            describe_http_error(e)
        ))
    })?;
    Ok((resp.proposal, resp.duplicate, resp.current_room_head_seq))
}

async fn decode_proposal_update_response(
    res: reqwest::Response,
) -> Result<(cielon_proto::SessionProposal, bool, bool, u64), EngineError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Resp {
        proposal: cielon_proto::SessionProposal,
        #[serde(default)]
        changed: bool,
        #[serde(default)]
        idempotent: bool,
        #[serde(default)]
        current_room_head_seq: u64,
    }
    let resp: Resp = res.json().await.map_err(|e| {
        EngineError::Other(format!(
            "malformed proposal response: {}",
            describe_http_error(e)
        ))
    })?;
    Ok((
        resp.proposal,
        resp.changed,
        resp.idempotent,
        resp.current_room_head_seq,
    ))
}

pub(crate) async fn http_status_to_engine_error(res: reqwest::Response) -> EngineError {
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let parsed_err = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("error")
                .or_else(|| v.get("message"))
                .and_then(|m| m.as_str())
                .map(ToOwned::to_owned)
        });
    if status == reqwest::StatusCode::FORBIDDEN {
        return EngineError::PermissionDenied(
            parsed_err.unwrap_or_else(|| "forbidden".to_string()),
        );
    }
    let detail = parsed_err.unwrap_or_else(|| {
        if text.trim().is_empty() {
            format!("HTTP {}", status.as_u16())
        } else {
            text
        }
    });
    EngineError::Other(detail)
}

async fn wait_auth_state_change(rx: &mut Option<watch::Receiver<AuthState>>) -> bool {
    match rx {
        Some(rx) => rx.changed().await.is_ok(),
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use futures::{SinkExt, StreamExt};
    use http_body_util::{BodyExt, Full};
    use hyper::body::Incoming;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper::{Method, Request, Response, StatusCode};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message as WsMessage;
    use cielon_proto::{OrgShareRole, SessionHostKind};

    fn test_share(chat_id: &str, role: ShareRole, frozen: bool) -> ShareSummary {
        ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: "dev-host".into(),
            host_kind: SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: format!("Chat {chat_id}"),
            org_role: OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen,
            archived: false,
            acl_version: 1,
            updated_at: 1000,
            role,
            members: Vec::new(),
            supports_control_grants: false,
            owner_driven_reason: None,
        }
    }

    #[test]
    fn delayed_share_response_must_not_replace_a_newer_org_event() {
        let org = OrgSync::disabled();
        let older = test_share("c1", ShareRole::Driver, false);
        let mut newer = older.clone();
        newer.acl_version = 2;
        newer.frozen = true;
        // Live event wins the race with a response to an earlier request.
        org.upsert_share_cache(newer);
        org.upsert_share_cache(older);
        let current = org.share_for("c1").unwrap();
        assert_eq!((current.acl_version, current.frozen), (2, true));
    }

    #[test]
    fn share_removal_tombstones_block_delayed_resurrection_and_allow_higher_version_reshare() {
        let org = OrgSync::disabled();
        let v1 = test_share("c1", ShareRole::Driver, false);
        let mut v2 = v1.clone();
        v2.acl_version = 2;
        v2.frozen = true;

        org.upsert_share_cache(v1.clone());
        org.remove_share_cache("c1", Some(3));
        assert!(org.share_for("c1").is_none());

        // Delayed upsert or snapshot at <= 3 must not resurrect c1.
        org.upsert_share_cache(v2.clone());
        assert!(org.share_for("c1").is_none());

        let other = test_share("c2", ShareRole::Viewer, false);
        org.replace_shares_cache(vec![v2, other.clone()]);
        assert!(org.share_for("c1").is_none());
        assert_eq!(org.share_for("c2").unwrap().chat_id, "c2");

        // Re-share at acl_version = 4 > 3 is accepted.
        let mut v4 = v1.clone();
        v4.acl_version = 4;
        org.upsert_share_cache(v4);
        assert_eq!(org.share_for("c1").unwrap().acl_version, 4);

        // Stale removal at version 3 cannot remove v4.
        org.remove_share_cache("c1", Some(3));
        assert_eq!(org.share_for("c1").unwrap().acl_version, 4);

        // Delayed snapshot at v1 preserves cached v4 for c1.
        org.replace_shares_cache(vec![v1, other]);
        assert_eq!(org.share_for("c1").unwrap().acl_version, 4);

        // Epoch reset clears tombstones.
        org.remove_share_cache("c1", Some(5));
        assert!(org.share_for("c1").is_none());
        org.set_feed_state(SubscriptionState::Loading, Some("org-2".into()), true, None);
        let mut next_org_v1 = test_share("c1", ShareRole::Viewer, false);
        next_org_v1.org_id = "org-2".into();
        org.upsert_share_cache(next_org_v1);
        assert_eq!(org.share_for("c1").unwrap().org_id, "org-2");
    }

    #[tokio::test]
    async fn org_sync_caches_and_resets_org_features_from_hello_and_policies_endpoint() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let policies_calls = Arc::new(AtomicUsize::new(0));
        let policies_calls_srv = policies_calls.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let policies_calls = policies_calls_srv.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 1024];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]);
                    if head.contains("Upgrade: websocket") || head.contains("upgrade: websocket") {
                        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                            return;
                        };
                        let hello = if head.contains("/org/org-1/ws") {
                            serde_json::json!({
                                "type": "hello",
                                "orgId": "org-1",
                                "features": {
                                    "multiplayer": true,
                                    "driving": false,
                                    "orgCloud": false,
                                    "orgCatalog": true
                                },
                                "shares": []
                            })
                        } else {
                            // Older org room response without `features` defaults all flags to true.
                            serde_json::json!({
                                "type": "hello",
                                "orgId": "org-2",
                                "shares": []
                            })
                        };
                        let _ = ws.send(WsMessage::Text(hello.to_string())).await;
                        while ws.next().await.is_some() {}
                        return;
                    }
                    let _ = http1::Builder::new()
                        .serve_connection(
                            hyper_util_compat_io(stream),
                            service_fn(move |req: Request<Incoming>| {
                                let policies_calls = policies_calls.clone();
                                async move {
                                    if req.method() == Method::GET
                                        && req.uri().path() == "/org/org-1/policies"
                                    {
                                        let call = policies_calls.fetch_add(1, Ordering::SeqCst);
                                        let payload = if call == 0 {
                                            serde_json::json!({
                                                "policies": { "orgCloudEnabled": true },
                                                "features": {
                                                    "multiplayer": true,
                                                    "driving": true,
                                                    "orgCloud": false,
                                                    "orgCatalog": false
                                                }
                                            })
                                        } else {
                                            // Omitted `features` defaults all flags to true.
                                            serde_json::json!({
                                                "policies": { "orgCloudEnabled": false }
                                            })
                                        };
                                        return Ok::<_, std::convert::Infallible>(json_resp(
                                            StatusCode::OK,
                                            payload,
                                        ));
                                    }
                                    Ok(json_resp(
                                        StatusCode::NOT_FOUND,
                                        serde_json::json!({ "error": "not_found" }),
                                    ))
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = crate::auth::AuthConfig::new(format!("http://{addr}"), tmp.path());
        cfg.dev_user_id = "u-admin".into();
        cfg.pinned_org_id = Some("org-1".into());
        let auth = crate::auth::Auth::new(cfg);
        let edge = EdgeConfig::new(format!("http://{addr}"), Arc::new(auth.clone()))
            .with_device("dev-1")
            .with_org(Some("org-1".into()));
        let org_sync = OrgSync::new(WorkspaceScope::Synced, Some(edge), "dev-1".into());
        assert_eq!(org_sync.features(), OrgFeatures::default());
        org_sync.attach_auth(auth);

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if !org_sync.features().driving && !org_sync.features().org_cloud {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("hello populates OrgFeatures");

        let (policies, features) = org_sync.fetch_policies().await.unwrap();
        assert!(policies.org_cloud_enabled);
        assert_eq!(
            features,
            OrgFeatures {
                multiplayer: true,
                driving: true,
                org_cloud: false,
                org_catalog: false,
            }
        );
        assert_eq!(org_sync.features(), features);

        let (policies2, features2) = org_sync.fetch_policies().await.unwrap();
        assert!(!policies2.org_cloud_enabled);
        assert_eq!(features2, OrgFeatures::default());
        assert_eq!(org_sync.features(), OrgFeatures::default());

        // Switching to an org whose Hello omits `features` resets/defaults cleanly to all true.
        let mut cfg2 = crate::auth::AuthConfig::new(format!("http://{addr}"), tmp.path());
        cfg2.dev_user_id = "u-admin".into();
        cfg2.pinned_org_id = Some("org-2".into());
        let auth2 = crate::auth::Auth::new(cfg2);
        org_sync.attach_auth(auth2);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if org_sync.active_org_id().as_deref() == Some("org-2")
                    && org_sync.shares_feed_snapshot().state == SubscriptionState::Ready
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("org-2 converged");
        assert_eq!(org_sync.features(), OrgFeatures::default());

        org_sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn org_sync_ws_and_http_crud_and_child_registration() {
        let recorded_children: Arc<Mutex<Vec<serde_json::Value>>> =
            Arc::new(Mutex::new(Vec::new()));
        let share_state: Arc<Mutex<HashMap<String, ShareSummary>>> = Arc::new(Mutex::new({
            let mut map = HashMap::new();
            map.insert(
                "chat-seed".into(),
                test_share("chat-seed", ShareRole::Viewer, false),
            );
            map
        }));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let children_srv = recorded_children.clone();
        let shares_srv = share_state.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let children = children_srv.clone();
                let shares = shares_srv.clone();
                tokio::spawn(async move {
                    // Peek to see if this is a WebSocket upgrade.
                    let mut peek = [0u8; 1024];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]);
                    if head.contains("Upgrade: websocket") || head.contains("upgrade: websocket") {
                        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                            return;
                        };
                        let seed: Vec<_> = lock(&shares).values().cloned().collect();
                        let _ = ws
                            .send(WsMessage::Text(
                                serde_json::json!({
                                    "type": "hello",
                                    "orgId": "org-1",
                                    "policies": OrgPolicies {
                                        org_cloud_enabled: true,
                                        ..OrgPolicies::default()
                                    },
                                    "shares": seed,
                                    "revocationEpoch": 1
                                })
                                .to_string(),
                            ))
                            .await;
                        while ws.next().await.is_some() {}
                        return;
                    }

                    let io = hyper_util_compat_io(stream);
                    let _ = http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(move |req: Request<Incoming>| {
                                let children = children.clone();
                                let shares = shares.clone();
                                async move {
                                    let path = req.uri().path().to_string();
                                    let method = req.method().clone();
                                    let body_bytes = req
                                        .into_body()
                                        .collect()
                                        .await
                                        .map(|c| c.to_bytes())
                                        .unwrap_or_default();
                                    let body_json: serde_json::Value =
                                        serde_json::from_slice(&body_bytes).unwrap_or_default();

                                    if method == Method::GET && path == "/org/org-1/shares" {
                                        let list: Vec<_> = lock(&shares).values().cloned().collect();
                                        return Ok::<_, std::convert::Infallible>(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({ "shares": list }),
                                        ));
                                    }
                                    if path == "/org/org-1/shares/children"
                                        && method == Method::POST
                                    {
                                        lock(&children).push(body_json.clone());
                                        return Ok(json_resp(StatusCode::OK, body_json));
                                    }
                                    if let Some(rest) = path.strip_prefix("/org/org-1/shares/") {
                                        if let Some((chat_id, suffix)) = rest.split_once("/members")
                                        {
                                            if method == Method::POST && suffix.is_empty() {
                                                let mut map = lock(&shares);
                                                if let Some(share) = map.get_mut(chat_id) {
                                                    share.members.push(cielon_proto::ShareMember {
                                                        user_id: body_json["userId"]
                                                            .as_str()
                                                            .unwrap_or_default()
                                                            .into(),
                                                        role: serde_json::from_value(
                                                            body_json["role"].clone(),
                                                        )
                                                        .unwrap_or(ShareRole::Viewer),
                                                        invited_by: "u-owner".into(),
                                                        created_at: 2000,
                                                    });
                                                    let cloned = share.clone();
                                                    return Ok(json_resp(
                                                        StatusCode::OK,
                                                        serde_json::json!({ "share": cloned }),
                                                    ));
                                                }
                                            }
                                            if method == Method::DELETE
                                                && let Some(uid) = suffix.strip_prefix('/')
                                            {
                                                let mut map = lock(&shares);
                                                if let Some(share) = map.get_mut(chat_id) {
                                                    share.members.retain(|m| m.user_id != uid);
                                                    let cloned = share.clone();
                                                    return Ok(json_resp(
                                                        StatusCode::OK,
                                                        serde_json::json!({ "share": cloned }),
                                                    ));
                                                }
                                            }
                                        } else if method == Method::GET {
                                            if let Some(share) = lock(&shares).get(rest).cloned() {
                                                return Ok(json_resp(
                                                    StatusCode::OK,
                                                    serde_json::json!({ "share": share }),
                                                ));
                                            }
                                            return Ok(json_resp(
                                                StatusCode::NOT_FOUND,
                                                serde_json::json!({ "error": "not_found" }),
                                            ));
                                        } else if method == Method::PUT {
                                            if rest == "chat-forbidden" {
                                                return Ok(json_resp(
                                                    StatusCode::FORBIDDEN,
                                                    serde_json::json!({ "error": "read_only" }),
                                                ));
                                            }
                                            let mut share =
                                                test_share(rest, ShareRole::Owner, false);
                                            if let Some(t) = body_json["title"].as_str() {
                                                share.title = t.to_string();
                                            }
                                            lock(&shares).insert(rest.to_string(), share.clone());
                                            return Ok(json_resp(
                                                StatusCode::OK,
                                                serde_json::json!({ "share": share }),
                                            ));
                                        } else if method == Method::DELETE {
                                            lock(&shares).remove(rest);
                                            return Ok(json_resp(
                                                StatusCode::OK,
                                                serde_json::json!({ "ok": true }),
                                            ));
                                        }
                                    }
                                    Ok(json_resp(
                                        StatusCode::NOT_FOUND,
                                        serde_json::json!({ "error": "not_found" }),
                                    ))
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-1")
            .with_org(Some("org-1".into()));
        let org_sync = OrgSync::new(WorkspaceScope::Synced, Some(edge.clone()), "dev-1".into());
        org_sync.start_with_edge(edge);

        let mut shares_rx = org_sync.watch_shares();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if org_sync.share_for("chat-seed").is_some() {
                    break;
                }
                shares_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("WS hello populates shares");

        assert!(org_sync.policies_snapshot().org_cloud_enabled);
        assert!(org_sync.is_read_only("chat-seed"));
        // --sub-- child inherits viewer read-only from parent
        assert!(org_sync.is_read_only("chat-seed--sub--tool-1"));

        // register_share_child propagates child registration non-blockingly
        org_sync.register_share_child("child-1", "chat-seed", None);
        assert!(org_sync.is_read_only("child-1"));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if !lock(&recorded_children).is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("register_share_child posts POST /org/org-1/shares/children");
        assert_eq!(lock(&recorded_children)[0]["childChatId"], "child-1");
        assert_eq!(lock(&recorded_children)[0]["parentChatId"], "chat-seed");

        // CRUD mutations
        let created = org_sync
            .update_share("chat-new", serde_json::json!({ "title": "Shared One" }))
            .await
            .unwrap();
        assert_eq!(created.title, "Shared One");
        assert_eq!(
            org_sync.get_share("chat-new").await.unwrap().unwrap().title,
            "Shared One"
        );
        let with_member = org_sync
            .add_member("chat-new", "u-driver", ShareRole::Driver, true)
            .await
            .unwrap();
        assert_eq!(with_member.members.len(), 1);
        let after_remove = org_sync
            .remove_member("chat-new", "u-driver")
            .await
            .unwrap()
            .unwrap();
        assert!(after_remove.members.is_empty());
        org_sync.delete_share("chat-new").await.unwrap();
        assert!(org_sync.share_for("chat-new").is_none());

        // 403 maps cleanly to EngineError::PermissionDenied
        let err = org_sync
            .update_share("chat-forbidden", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::PermissionDenied(ref m) if m == "read_only"));

        org_sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn org_sync_tracks_feed_states_and_dedups_hello_and_live_notifications() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

        let local = OrgSync::disabled();
        assert_eq!(local.shares_feed_snapshot().state, SubscriptionState::Ready);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let attempt = Arc::new(AtomicUsize::new(0));
        let attempt_srv = attempt.clone();
        let send_live = Arc::new(tokio::sync::Notify::new());
        let send_live_srv = send_live.clone();
        let drop_conn1 = Arc::new(tokio::sync::Notify::new());
        let drop_conn1_srv = drop_conn1.clone();
        let revoke_conn2 = Arc::new(tokio::sync::Notify::new());
        let revoke_conn2_srv = revoke_conn2.clone();

        let server = tokio::spawn(async move {
            // Connection 1: hello with unreadNotifications [n1, n2] and share s1
            let (stream1, _) = listener.accept().await.unwrap();
            attempt_srv.fetch_add(1, Ordering::SeqCst);
            let mut ws1 = tokio_tungstenite::accept_async(stream1).await.unwrap();
            let s1 = test_share("chat-1", ShareRole::Viewer, false);
            ws1.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [s1],
                    "revocationEpoch": 1,
                    "unreadNotifications": [
                        {
                            "id": "n1",
                            "recipientUserId": "u1",
                            "kind": "mention",
                            "chatId": "chat-1",
                            "actorUserId": "u2",
                            "payload": { "bodyPreview": "one" },
                            "createdAt": 100
                        },
                        {
                            "id": "n2",
                            "recipientUserId": "u1",
                            "kind": "mention",
                            "chatId": "chat-1",
                            "actorUserId": "u2",
                            "payload": { "bodyPreview": "two" },
                            "createdAt": 200
                        }
                    ]
                })
                .to_string(),
            ))
            .await
            .unwrap();

            // Wait to send live notifications: duplicate n2 + unseen n3
            send_live_srv.notified().await;
            for (id, body, ts) in [("n2", "two", 200), ("n3", "three", 300)] {
                ws1.send(WsMessage::Text(
                    serde_json::json!({
                        "type": "notification",
                        "notification": {
                            "id": id,
                            "recipientUserId": "u1",
                            "kind": "mention",
                            "chatId": "chat-1",
                            "actorUserId": "u2",
                            "payload": { "bodyPreview": body },
                            "createdAt": ts
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            }

            // Drop connection 1 -> Disconnected preserving cached shares
            drop_conn1_srv.notified().await;
            drop(ws1);

            // Connection 2: hello with unreadNotifications [n2, n3, n4], then 4403 close -> Failed
            let (stream2, _) = listener.accept().await.unwrap();
            attempt_srv.fetch_add(1, Ordering::SeqCst);
            let mut ws2 = tokio_tungstenite::accept_async(stream2).await.unwrap();
            let s1_re = test_share("chat-1", ShareRole::Viewer, false);
            ws2.send(WsMessage::Text(
                serde_json::json!({
                    "type": "hello",
                    "orgId": "org-1",
                    "shares": [s1_re],
                    "revocationEpoch": 2,
                    "unreadNotifications": [
                        {
                            "id": "n2",
                            "recipientUserId": "u1",
                            "kind": "mention",
                            "chatId": "chat-1",
                            "actorUserId": "u2",
                            "payload": { "bodyPreview": "two" },
                            "createdAt": 200
                        },
                        {
                            "id": "n3",
                            "recipientUserId": "u1",
                            "kind": "mention",
                            "chatId": "chat-1",
                            "actorUserId": "u2",
                            "payload": { "bodyPreview": "three" },
                            "createdAt": 300
                        },
                        {
                            "id": "n4",
                            "recipientUserId": "u1",
                            "kind": "share_invited",
                            "chatId": "chat-2",
                            "actorUserId": "u2",
                            "payload": { "title": "four" },
                            "createdAt": 400
                        }
                    ]
                })
                .to_string(),
            ))
            .await
            .unwrap();

            revoke_conn2_srv.notified().await;
            ws2.close(Some(CloseFrame {
                code: CloseCode::Library(4403),
                reason: "membership_revoked".into(),
            }))
            .await
            .unwrap();
            let _ = ws2.next().await;
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-1")
            .with_org(Some("org-1".into()));
        let org_sync = OrgSync::new(WorkspaceScope::Synced, Some(edge.clone()), "dev-1".into());
        assert_eq!(
            org_sync.shares_feed_snapshot().state,
            SubscriptionState::Loading
        );

        let mut feed_rx = org_sync.watch_shares_feed();
        let mut notif_rx = org_sync.subscribe_notifications();
        org_sync.start_with_edge(edge);

        // Wait for Ready after Hello 1
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if feed_rx.borrow().state == SubscriptionState::Ready {
                    break;
                }
                feed_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("Hello 1 transitions feed to Ready");
        assert_eq!(feed_rx.borrow().shares.len(), 1);

        // Expect n1 and n2
        let mut received_ids = Vec::new();
        for _ in 0..2 {
            received_ids.push(notif_rx.recv().await.unwrap().id);
        }
        assert_eq!(received_ids, vec!["n1", "n2"]);

        // Trigger live notifications [n2 (dup), n3 (new)]
        send_live.notify_one();
        let third = tokio::time::timeout(std::time::Duration::from_secs(2), notif_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(third.id, "n3");

        // Trigger drop -> Disconnected preserves cached share
        drop_conn1.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if feed_rx.borrow().state == SubscriptionState::Disconnected {
                    break;
                }
                feed_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("WS drop transitions feed to Disconnected");
        {
            let snap = feed_rx.borrow();
            assert_eq!(snap.shares.len(), 1, "cached shares must stay during drop");
            assert!(snap.error.is_some());
        }

        // Wait for reconnect Ready -> only n4 arrives (n2, n3 deduped)
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if feed_rx.borrow().state == SubscriptionState::Ready {
                    break;
                }
                feed_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("Hello 2 restores Ready");
        let fourth = tokio::time::timeout(std::time::Duration::from_secs(2), notif_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fourth.id, "n4");
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), notif_rx.recv())
                .await
                .is_err(),
            "duplicate notifications must not be re-emitted"
        );

        // Trigger 4403 revocation -> Failed clears shares
        revoke_conn2.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if feed_rx.borrow().state == SubscriptionState::Failed {
                    break;
                }
                feed_rx.changed().await.unwrap();
            }
        })
        .await
        .expect("4403 transitions feed to Failed");
        {
            let snap = feed_rx.borrow();
            assert!(snap.shares.is_empty(), "Failed must clear shares");
            assert!(snap.error.is_some());
        }

        org_sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn org_sync_converges_signing_keys_and_catalog_across_reconnect_and_org_switch() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        use cielon_proto::{OrgCatalogItem, OrgCatalogKind, OrgSigningKey};

        let key_a = OrgSigningKey {
            key: "key-a".into(),
            fingerprint: "fpa".into(),
            label: "Alpha Key".into(),
            added_by: "u-admin".into(),
            created_at: 100,
            revoked_at: None,
            revoked_by: None,
        };
        let key_b = OrgSigningKey {
            key: "key-b".into(),
            fingerprint: "fpb".into(),
            label: "Beta Key".into(),
            added_by: "u-admin".into(),
            created_at: 200,
            revoked_at: None,
            revoked_by: None,
        };
        let item_1 = OrgCatalogItem {
            kind: OrgCatalogKind::Theme,
            id: "acme-dark".into(),
            version: "1.0.0".into(),
            name: "Acme Dark".into(),
            description: "".into(),
            sha256: "abc".into(),
            r2_key: "r2".into(),
            signing_key: "key-a".into(),
            signer_fingerprint: "fpa".into(),
            signer_label: "Alpha Key".into(),
            signer_revoked: false,
            org_verified: true,
            signature: "sig".into(),
            recommended: true,
            auto_load_cloud: true,
            published_by: "u-admin".into(),
            published_at: 100,
        };

        let ws_conn_count = Arc::new(AtomicUsize::new(0));
        let keys_state = Arc::new(Mutex::new(vec![key_a.clone()]));
        let items_state = Arc::new(Mutex::new(vec![item_1.clone()]));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_count_srv = ws_conn_count.clone();
        let keys_srv = keys_state.clone();
        let items_srv = items_state.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let ws_count = ws_count_srv.clone();
                let keys_srv = keys_srv.clone();
                let items_srv = items_srv.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 1024];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]);
                    if head.contains("Upgrade: websocket") || head.contains("upgrade: websocket") {
                        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                            return;
                        };
                        let conn_no = ws_count.fetch_add(1, Ordering::SeqCst);
                        let keys_now = keys_srv.lock().unwrap().clone();
                        let items_now = items_srv.lock().unwrap().clone();
                        let hello = serde_json::json!({
                            "type": "hello",
                            "orgId": "org-1",
                            "shares": [],
                            "signingKeys": keys_now,
                            "catalogItems": items_now,
                        });
                        let _ = ws.send(WsMessage::Text(hello.to_string())).await;
                        if conn_no == 0 {
                            tokio::time::sleep(Duration::from_millis(120)).await;
                            let _ = ws.close(None).await;
                        } else {
                            while ws.next().await.is_some() {}
                        }
                        return;
                    }

                    let _ = http1::Builder::new()
                        .serve_connection(
                            hyper_util_compat_io(stream),
                            service_fn(move |req: Request<Incoming>| {
                                let keys_srv = keys_srv.clone();
                                let items_srv = items_srv.clone();
                                async move {
                                    let method = req.method().clone();
                                    let path = req.uri().path().to_owned();
                                    if method == Method::GET && path == "/org/org-1/signing-keys" {
                                        let k = keys_srv.lock().unwrap().clone();
                                        return Ok::<_, std::convert::Infallible>(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({ "keys": k }),
                                        ));
                                    }
                                    if method == Method::GET && path == "/org/org-1/catalog" {
                                        let items = items_srv.lock().unwrap().clone();
                                        return Ok(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({ "items": items }),
                                        ));
                                    }
                                    if method == Method::GET && path == "/org/org-1/shares" {
                                        return Ok(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({ "shares": [] }),
                                        ));
                                    }
                                    Ok(json_resp(
                                        StatusCode::NOT_FOUND,
                                        serde_json::json!({ "error": "not_found" }),
                                    ))
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = crate::auth::AuthConfig::new(format!("http://{addr}"), tmp.path());
        cfg.dev_user_id = "u-admin".into();
        cfg.pinned_org_id = Some("org-1".into());
        let auth = crate::auth::Auth::new(cfg);
        let edge = EdgeConfig::new(format!("http://{addr}"), Arc::new(auth.clone()))
            .with_device("dev-1")
            .with_org(Some("org-1".into()));
        let org_sync = OrgSync::new(WorkspaceScope::Synced, Some(edge), "dev-1".into());
        org_sync.attach_auth(auth);

        // First connection delivers key_a + item_1 via Hello.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (org_k, keys) = org_sync.signing_keys_snapshot();
                let (org_i, items) = org_sync.catalog_items_snapshot();
                if org_k.as_deref() == Some("org-1")
                    && keys == vec![key_a.clone()]
                    && org_i.as_deref() == Some("org-1")
                    && items == vec![item_1.clone()]
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("initial Hello populates caches");

        // Update Edge state before second WS connection; reconnect Hello converges identically to a fresh client!
        {
            *keys_state.lock().unwrap() = vec![key_a.clone(), key_b.clone()];
            items_state.lock().unwrap().clear();
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (_org, keys) = org_sync.signing_keys_snapshot();
                let (_org_i, items) = org_sync.catalog_items_snapshot();
                if keys.iter().any(|k| k.key == "key-b") && items.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("reconnect converges signing keys and deleted catalog items cleanly");

        // Switching active org clears cached org signing keys and catalog items immediately.
        let mut cfg2 = crate::auth::AuthConfig::new(format!("http://{addr}"), tmp.path());
        cfg2.dev_user_id = "u-admin".into();
        cfg2.pinned_org_id = Some("org-2".into());
        let auth2 = crate::auth::Auth::new(cfg2);
        org_sync.attach_auth(auth2);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let (org_k, keys) = org_sync.signing_keys_snapshot();
                let (org_i, items) = org_sync.catalog_items_snapshot();
                if org_k.as_deref() == Some("org-2")
                    && keys.is_empty()
                    && org_i.as_deref() == Some("org-2")
                    && items.is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("org switch clears previous org caches");

        org_sync.shutdown();
        server.abort();
    }

    #[test]
    fn inbox_feed_monotonic_visits_sync_and_revocation_purge() {
        let sync = OrgSync::new(WorkspaceScope::Synced, None, "dev-1".into());
        sync.apply_inbox_hello(
            "org-1".into(),
            vec![
                OrgNotification {
                    id: "n-1".into(),
                    recipient_user_id: "u-me".into(),
                    actor_user_id: "u-ada".into(),
                    kind: "mention".into(),
                    chat_id: Some("c-1".into()),
                    payload: serde_json::json!({ "commentId": "cmt-1" }),
                    created_at: 1000,
                    read_at: None,
                },
                OrgNotification {
                    id: "n-2".into(),
                    recipient_user_id: "u-me".into(),
                    actor_user_id: "u-ada".into(),
                    kind: "review_request".into(),
                    chat_id: Some("c-2".into()),
                    payload: serde_json::json!({ "commentId": "cmt-2" }),
                    created_at: 2000,
                    read_at: None,
                },
            ],
            5,
            vec![ChatVisitCursor {
                chat_id: "c-1".into(),
                user_id: "u-me".into(),
                last_visited_at: 1500,
                last_message_id: Some("m-10".into()),
                last_comment_seq: 4,
                last_reaction_seq: 2,
                updated_at: 1500,
            }],
        );
        let snap = sync.inbox_feed_snapshot();
        assert_eq!(snap.state, SubscriptionState::Ready);
        assert_eq!(snap.unread_count, 5);
        assert_eq!(snap.notifications.len(), 2);
        assert_eq!(snap.notifications[0].id, "n-2");

        // Mark n-1 read via notifications_sync converges unread_count and read_at.
        sync.apply_notifications_sync(NotificationsSyncEvent {
            unread_count: 4,
            read_ids: vec!["n-1".into()],
            read_at: Some(2500),
            ..NotificationsSyncEvent::default()
        });
        let after_read = sync.inbox_feed_snapshot();
        assert_eq!(after_read.unread_count, 4);
        assert_eq!(
            after_read
                .notifications
                .iter()
                .find(|n| n.id == "n-1")
                .and_then(|n| n.read_at),
            Some(2500)
        );

        // Stale tie visit replay with lower watermarks must not overwrite last_message_id.
        sync.upsert_inbox_visit(ChatVisitCursor {
            chat_id: "c-1".into(),
            user_id: "u-me".into(),
            last_visited_at: 1500,
            last_message_id: Some("m-older".into()),
            last_comment_seq: 2,
            last_reaction_seq: 1,
            updated_at: 1500,
        });
        let visit = sync
            .inbox_feed_snapshot()
            .visits
            .into_iter()
            .find(|v| v.chat_id == "c-1")
            .unwrap();
        assert_eq!(visit.last_message_id.as_deref(), Some("m-10"));
        assert_eq!(visit.last_comment_seq, 4);

        // Newer visit advances cleanly.
        sync.upsert_inbox_visit(ChatVisitCursor {
            chat_id: "c-1".into(),
            user_id: "u-me".into(),
            last_visited_at: 2600,
            last_message_id: Some("m-12".into()),
            last_comment_seq: 6,
            last_reaction_seq: 3,
            updated_at: 2600,
        });
        let visit2 = sync
            .inbox_feed_snapshot()
            .visits
            .into_iter()
            .find(|v| v.chat_id == "c-1")
            .unwrap();
        assert_eq!(visit2.last_message_id.as_deref(), Some("m-12"));
        assert_eq!(visit2.last_comment_seq, 6);

        // Revoking/unsharing c-2 purges c-2 notifications & visits and updates unread_count.
        sync.purge_inbox_chat("c-2");
        let after_purge = sync.inbox_feed_snapshot();
        assert_eq!(after_purge.unread_count, 3);
        assert!(after_purge.notifications.iter().all(|n| n.chat_id.as_deref() != Some("c-2")));

        // Switching org clears inbox notifications, unread count, and visits immediately.
        sync.set_feed_state(SubscriptionState::Loading, Some("org-2".into()), false, None);
        let switched = sync.inbox_feed_snapshot();
        assert_eq!(switched.org_id.as_deref(), Some("org-2"));
        assert_eq!(switched.unread_count, 0);
        assert!(switched.notifications.is_empty());
        assert!(switched.visits.is_empty());
        assert_eq!(percent_encode_component("dec/1 a&b"), "dec%2F1%20a%26b");
    }

    #[tokio::test]
    async fn inbox_async_http_respects_org_switch_and_newer_ws_updates() {
        use hyper::body::Incoming;
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper::{Method, Request, StatusCode};

        let gate = Arc::new(tokio::sync::Notify::new());
        let entered = Arc::new(tokio::sync::Notify::new());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let gate_srv = gate.clone();
        let entered_srv = entered.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let gate_srv = gate_srv.clone();
                let entered_srv = entered_srv.clone();
                tokio::spawn(async move {
                    let _ = http1::Builder::new()
                        .serve_connection(
                            hyper_util_compat_io(stream),
                            service_fn(move |req: Request<Incoming>| {
                                let gate_srv = gate_srv.clone();
                                let entered_srv = entered_srv.clone();
                                async move {
                                    let method = req.method().clone();
                                    let path = req.uri().path().to_owned();
                                    entered_srv.notify_one();
                                    gate_srv.notified().await;
                                    if method == Method::GET && path == "/org/org-1/notifications" {
                                        return Ok::<_, std::convert::Infallible>(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({
                                                "notifications": [{
                                                    "id": "stale_req",
                                                    "recipientUserId": "u-me",
                                                    "actorUserId": "u-ada",
                                                    "kind": "pending_decision",
                                                    "chatId": "c-1",
                                                    "payload": { "decisionId": "d-1" },
                                                    "createdAt": 1000,
                                                    "readAt": null
                                                }],
                                                "unreadCount": 1,
                                                "hasMore": false
                                            }),
                                        ));
                                    }
                                    if method == Method::POST
                                        && path == "/org/org-1/notifications/n-old/read"
                                    {
                                        return Ok(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({ "unreadCount": 9, "readAt": 2000 }),
                                        ));
                                    }
                                    if method == Method::POST
                                        && path == "/org/org-1/notifications/read-all"
                                    {
                                        return Ok(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({ "unreadCount": 7, "readAt": 2100 }),
                                        ));
                                    }
                                    if method == Method::PUT && path == "/org/org-1/visits/c-1" {
                                        return Ok(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({
                                                "visit": {
                                                    "chatId": "c-1",
                                                    "userId": "u-me",
                                                    "lastVisitedAt": 3000,
                                                    "lastMessageId": "m-old",
                                                    "lastCommentSeq": 1,
                                                    "lastReactionSeq": 0,
                                                    "updatedAt": 3000
                                                }
                                            }),
                                        ));
                                    }
                                    Ok(json_resp(
                                        StatusCode::NOT_FOUND,
                                        serde_json::json!({ "error": "not_found" }),
                                    ))
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = crate::auth::AuthConfig::new(format!("http://{addr}"), tmp.path());
        cfg.dev_user_id = "u-me".into();
        cfg.pinned_org_id = Some("org-1".into());
        let auth = crate::auth::Auth::new(cfg);
        let edge = EdgeConfig::new(format!("http://{addr}"), Arc::new(auth))
            .with_device("dev-1")
            .with_org(Some("org-1".into()));
        let sync = OrgSync::new(WorkspaceScope::Synced, Some(edge), "dev-1".into());
        sync.apply_inbox_hello("org-1".into(), Vec::new(), 0, Vec::new());

        // 1. Late HTTP list_notifications must not clobber a newer WS clear that arrived in flight.
        let sync_clone = sync.clone();
        let list_task =
            tokio::spawn(async move { sync_clone.list_notifications(50, None, None, false, None).await });
        entered.notified().await;
        sync.apply_notifications_sync(NotificationsSyncEvent {
            unread_count: 0,
            cleared_ids: vec!["stale_req".into()],
            ..NotificationsSyncEvent::default()
        });
        gate.notify_one();
        let _ = list_task.await.unwrap().unwrap();
        let snap = sync.inbox_feed_snapshot();
        assert_eq!(snap.unread_count, 0);
        assert!(snap.notifications.is_empty());

        // 2. mark_notification_read, mark_all_notifications_read, and record_chat_visit ignore
        //    async replies if org scope switched while the HTTP request was in flight.
        for op in ["read_one", "read_all", "visit"] {
            *lock(&sync.inner.org_id) = Some("org-1".into());
            sync.apply_inbox_hello("org-1".into(), Vec::new(), 0, Vec::new());
            let s = sync.clone();
            let task = tokio::spawn(async move {
                match op {
                    "read_one" => {
                        let _ = s.mark_notification_read("n-old").await;
                    }
                    "read_all" => {
                        let _ = s.mark_all_notifications_read(None, None, None).await;
                    }
                    _ => {
                        let _ = s.record_chat_visit("c-1", Some(3000), Some("m-old"), 1, 0).await;
                    }
                }
            });
            entered.notified().await;
            *lock(&sync.inner.org_id) = Some("org-2".into());
            sync.apply_inbox_hello("org-2".into(), Vec::new(), 0, Vec::new());
            gate.notify_one();
            task.await.unwrap();
            let snap2 = sync.inbox_feed_snapshot();
            assert_eq!(snap2.org_id.as_deref(), Some("org-2"), "op={op}");
            assert_eq!(snap2.unread_count, 0, "op={op}");
            assert!(snap2.visits.is_empty(), "op={op}");
        }

        sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn update_share_only_sets_supports_control_grants_for_local_host_device() {
        let captured = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let cap_srv = captured.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let cap = cap_srv.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                        let cap = cap.clone();
                        async move {
                            let bytes = req.into_body().collect().await.unwrap().to_bytes();
                            let body: serde_json::Value =
                                serde_json::from_slice(&bytes).unwrap_or_default();
                            cap.lock().unwrap().push(body.clone());
                            let host_id = body
                                .get("hostDeviceId")
                                .and_then(|v| v.as_str())
                                .unwrap_or("dev-local");
                            let supports = body
                                .get("supportsControlGrants")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            Ok::<_, hyper::Error>(json_resp(
                                StatusCode::OK,
                                serde_json::json!({
                                    "share": {
                                        "chatId": "c-1",
                                        "rootChatId": "c-1",
                                        "orgId": "org-1",
                                        "ownerUserId": "u-owner",
                                        "hostDeviceId": host_id,
                                        "hostKind": "local",
                                        "title": "Share",
                                        "orgRole": "none",
                                        "localTerminalOptIn": false,
                                        "localWriteOptIn": false,
                                        "ownerOnlyApprovals": true,
                                        "frozen": false,
                                        "aclVersion": 1,
                                        "updatedAt": 100,
                                        "role": "owner",
                                        "members": [],
                                        "supportsControlGrants": supports
                                    }
                                }),
                            ))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util_compat_io(stream), svc)
                        .await;
                });
            }
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-local")
            .with_org(Some("org-1".into()));
        let sync = OrgSync::new(WorkspaceScope::Local, Some(edge), "dev-local".into());

        // Local host update -> automatically advertises supportsControlGrants: true.
        let _ = sync
            .update_share(
                "c-1",
                serde_json::json!({
                    "hostDeviceId": "dev-local",
                    "hostKind": "local",
                    "title": "Local"
                }),
            )
            .await
            .unwrap();
        // Remote host update -> MUST NOT fabricate supportsControlGrants: true!
        let _ = sync
            .update_share(
                "c-1",
                serde_json::json!({
                    "hostDeviceId": "dev-other-host",
                    "hostKind": "local",
                    "title": "Remote"
                }),
            )
            .await
            .unwrap();

        let bodies = captured.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0].get("supportsControlGrants"), Some(&serde_json::json!(true)));
        assert!(
            bodies[1].get("supportsControlGrants").is_none(),
            "remote host share update must not stamp supportsControlGrants=true: {:?}",
            bodies[1]
        );

        sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn sync_share_title_updates_owned_direct_share_and_ignores_others() {
        let captured = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
        let acl_counter = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let cap_srv = captured.clone();
        let acl_srv = acl_counter.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let cap = cap_srv.clone();
                let acl = acl_srv.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                        let cap = cap.clone();
                        let acl = acl.clone();
                        async move {
                            let path = req.uri().path().to_string();
                            let bytes = req.into_body().collect().await.unwrap().to_bytes();
                            let body: serde_json::Value =
                                serde_json::from_slice(&bytes).unwrap_or_default();
                            let chat_id = path.rsplit('/').next().unwrap_or("").to_string();
                            cap.lock().unwrap().push((chat_id.clone(), body.clone()));
                            let title = body
                                .get("title")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default()
                                .to_string();
                            let next_acl =
                                acl.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                            Ok::<_, hyper::Error>(json_resp(
                                StatusCode::OK,
                                serde_json::json!({
                                    "share": {
                                        "chatId": chat_id,
                                        "rootChatId": chat_id,
                                        "orgId": "org-1",
                                        "ownerUserId": "u-owner",
                                        "hostDeviceId": "dev-local",
                                        "hostKind": "local",
                                        "title": title,
                                        "orgRole": "none",
                                        "localTerminalOptIn": false,
                                        "localWriteOptIn": false,
                                        "ownerOnlyApprovals": true,
                                        "frozen": false,
                                        "aclVersion": next_acl,
                                        "updatedAt": 200 + next_acl,
                                        "role": "owner",
                                        "members": []
                                    }
                                }),
                            ))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util_compat_io(stream), svc)
                        .await;
                });
            }
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-local")
            .with_org(Some("org-1".into()));
        let sync = OrgSync::new(WorkspaceScope::Local, Some(edge), "dev-local".into());

        let mut owned = test_share("chat-owned", ShareRole::Owner, false);
        owned.title = "Old Title".into();
        let mut viewed = test_share("chat-viewer", ShareRole::Viewer, true);
        viewed.title = "Viewer Title".into();
        let mut driven = test_share("chat-driver", ShareRole::Driver, false);
        driven.title = "Driver Title".into();
        sync.seed_shares_for_test(vec![owned, viewed, driven]);
        lock(&sync.inner.children).insert("chat-child".into(), "chat-owned".into());

        // Non-owned, unshared, child, blank, or unchanged renames must NOT trigger PUTs.
        sync.sync_share_title("chat-unshared", "Whatever");
        sync.sync_share_title("chat-viewer", "Hacked");
        sync.sync_share_title("chat-driver", "Hacked");
        sync.sync_share_title("chat-child", "Subagent Title");
        sync.sync_share_title("chat-owned--sub--1", "Sub Title");
        sync.sync_share_title("chat-owned", "   ");
        sync.sync_share_title("chat-owned", "Old Title");
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        assert!(
            captured.lock().unwrap().is_empty(),
            "unexpected PUTs: {:?}",
            *captured.lock().unwrap()
        );

        // Owned direct share rename -> PUT { "title": "Renamed Shared Chat" } and updates cache.
        sync.sync_share_title("chat-owned", "  Renamed Shared Chat  ");
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if sync
                    .direct_share_for("chat-owned")
                    .is_some_and(|s| s.title == "Renamed Shared Chat")
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("share title should update in cache");

        let puts = captured.lock().unwrap().clone();
        assert_eq!(puts.len(), 1);
        assert_eq!(puts[0].0, "chat-owned");
        assert_eq!(puts[0].1["title"], "Renamed Shared Chat");

        sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn sync_share_title_coalesces_rapid_renames_including_reverting_to_original() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let captured = Arc::new(Mutex::new(Vec::<String>::new()));
        let acl_counter = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let entered_srv = entered.clone();
        let gate_srv = gate.clone();
        let cap_srv = captured.clone();
        let acl_srv = acl_counter.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let entered = entered_srv.clone();
                let gate = gate_srv.clone();
                let cap = cap_srv.clone();
                let acl = acl_srv.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                        let entered = entered.clone();
                        let gate = gate.clone();
                        let cap = cap.clone();
                        let acl = acl.clone();
                        async move {
                            let bytes = req.into_body().collect().await.unwrap().to_bytes();
                            let body: serde_json::Value =
                                serde_json::from_slice(&bytes).unwrap_or_default();
                            let title = body["title"].as_str().unwrap_or_default().to_string();
                            let seq = acl.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            cap.lock().unwrap().push(title.clone());
                            if seq == 1 {
                                entered.notify_one();
                                gate.notified().await;
                            }
                            Ok::<_, hyper::Error>(json_resp(
                                StatusCode::OK,
                                serde_json::json!({
                                    "share": {
                                        "chatId": "chat-rapid",
                                        "rootChatId": "chat-rapid",
                                        "orgId": "org-1",
                                        "ownerUserId": "u-owner",
                                        "hostDeviceId": "dev-local",
                                        "hostKind": "local",
                                        "title": title,
                                        "orgRole": "none",
                                        "localTerminalOptIn": false,
                                        "localWriteOptIn": false,
                                        "ownerOnlyApprovals": true,
                                        "frozen": false,
                                        "aclVersion": seq + 1,
                                        "updatedAt": 200 + seq,
                                        "role": "owner",
                                        "members": []
                                    }
                                }),
                            ))
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util_compat_io(stream), svc)
                        .await;
                });
            }
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-local")
            .with_org(Some("org-1".into()));
        let sync = OrgSync::new(WorkspaceScope::Local, Some(edge), "dev-local".into());
        let mut owned = test_share("chat-rapid", ShareRole::Owner, false);
        owned.title = "Original".into();
        sync.seed_shares_for_test(vec![owned]);

        sync.sync_share_title("chat-rapid", "Intermediate");
        entered.notified().await;
        // While "Intermediate" is in flight, rename to "Draft" and then revert back to "Original".
        sync.sync_share_title("chat-rapid", "Draft");
        sync.sync_share_title("chat-rapid", "Original");
        gate.notify_one();

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if captured.lock().unwrap().len() >= 2
                    && sync
                        .direct_share_for("chat-rapid")
                        .is_some_and(|s| s.title == "Original" && s.acl_version == 3)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("reverted title should sync after in-flight rename finishes");

        assert_eq!(
            *captured.lock().unwrap(),
            vec!["Intermediate".to_string(), "Original".to_string()]
        );

        sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn release_command_reservation_posts_release_phase_and_ignores_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
        let cap_srv = captured.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let cap = cap_srv.clone();
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            hyper_util_compat_io(stream),
                            hyper::service::service_fn(move |req: Request<Incoming>| {
                                let cap = cap.clone();
                                async move {
                                    let path = req.uri().path().to_string();
                                    let bytes = req
                                        .into_body()
                                        .collect()
                                        .await
                                        .map(|c| c.to_bytes())
                                        .unwrap_or_default();
                                    let body: serde_json::Value =
                                        serde_json::from_slice(&bytes).unwrap_or_default();
                                    cap.lock().unwrap().push((path.clone(), body));
                                    if path.contains("chat-err") {
                                        Ok::<_, hyper::Error>(json_resp(
                                            StatusCode::INTERNAL_SERVER_ERROR,
                                            serde_json::json!({ "error": "boom" }),
                                        ))
                                    } else {
                                        Ok::<_, hyper::Error>(json_resp(
                                            StatusCode::OK,
                                            serde_json::json!({ "allowed": false, "released": true }),
                                        ))
                                    }
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-host")
            .with_org(Some("org-1".into()));
        let sync = OrgSync::new(WorkspaceScope::Local, Some(edge), "dev-host".into());

        sync.release_command_reservation("chat-ok", "u-viewer", "cmd-1")
            .await;
        // Errors are best-effort and ignored without panicking.
        sync.release_command_reservation("chat-err", "u-viewer", "cmd-2")
            .await;

        let calls = captured.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "/chat2/chat-ok/control-grants/authorize-command");
        assert_eq!(
            calls[0].1,
            serde_json::json!({
                "userId": "u-viewer",
                "commandId": "cmd-1",
                "phase": "release"
            })
        );
        assert_eq!(calls[1].0, "/chat2/chat-err/control-grants/authorize-command");
        assert_eq!(calls[1].1["phase"], "release");

        sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn sync_share_owner_driven_reason_updates_owned_local_share_and_ignores_others() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
        let cap_srv = captured.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let cap = cap_srv.clone();
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            hyper_util_compat_io(stream),
                            hyper::service::service_fn(move |req: Request<Incoming>| {
                                let cap = cap.clone();
                                async move {
                                    let path = req.uri().path().to_string();
                                    let bytes = req
                                        .into_body()
                                        .collect()
                                        .await
                                        .map(|c| c.to_bytes())
                                        .unwrap_or_default();
                                    let body: serde_json::Value =
                                        serde_json::from_slice(&bytes).unwrap_or_default();
                                    cap.lock().unwrap().push((path.clone(), body.clone()));
                                    let chat_id = path.rsplit('/').next().unwrap_or_default();
                                    let reason = body.get("ownerDrivenReason").cloned().unwrap_or(serde_json::Value::Null);
                                    Ok::<_, hyper::Error>(json_resp(
                                        StatusCode::OK,
                                        serde_json::json!({
                                            "share": {
                                                "chatId": chat_id,
                                                "rootChatId": chat_id,
                                                "orgId": "org-1",
                                                "ownerUserId": "u-owner",
                                                "hostDeviceId": "dev-local",
                                                "hostKind": "local",
                                                "title": "Owned",
                                                "orgRole": "viewer",
                                                "localTerminalOptIn": false,
                                                "localWriteOptIn": false,
                                                "ownerOnlyApprovals": true,
                                                "frozen": false,
                                                "aclVersion": 2,
                                                "updatedAt": 2000,
                                                "role": "owner",
                                                "members": [],
                                                "supportsControlGrants": true,
                                                "ownerDrivenReason": reason
                                            }
                                        }),
                                    ))
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-local")
            .with_org(Some("org-1".into()));
        let sync = OrgSync::new(WorkspaceScope::Local, Some(edge), "dev-local".into());

        let mut owned_local = test_share("chat-owned", ShareRole::Owner, false);
        owned_local.host_device_id = "dev-local".into();
        let mut owned_remote = test_share("chat-remote", ShareRole::Owner, false);
        owned_remote.host_device_id = "dev-other".into();
        let mut viewer = test_share("chat-viewer", ShareRole::Viewer, false);
        viewer.host_device_id = "dev-local".into();
        sync.seed_shares_for_test(vec![owned_local, owned_remote, viewer]);

        // Unshared, non-owner, remote-hosted, and unchanged no-op are ignored.
        sync.sync_share_owner_driven_reason("chat-unshared", Some("antigravity_consumer_oauth".into()));
        sync.sync_share_owner_driven_reason("chat-remote", Some("antigravity_consumer_oauth".into()));
        sync.sync_share_owner_driven_reason("chat-viewer", Some("antigravity_consumer_oauth".into()));
        sync.sync_share_owner_driven_reason("chat-owned", None);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(captured.lock().unwrap().is_empty());

        // Setting ownerDrivenReason on owned local share sends PUT and updates share cache.
        sync.sync_share_owner_driven_reason(
            "chat-owned",
            Some("antigravity_consumer_oauth".into()),
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if sync
                    .direct_share_for("chat-owned")
                    .and_then(|s| s.owner_driven_reason)
                    .as_deref()
                    == Some("antigravity_consumer_oauth")
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("ownerDrivenReason set should sync");

        // Clearing ownerDrivenReason sends null and clears share cache.
        sync.sync_share_owner_driven_reason("chat-owned", None);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if sync
                    .direct_share_for("chat-owned")
                    .is_some_and(|s| s.owner_driven_reason.is_none())
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("ownerDrivenReason clear should sync");

        let calls = captured.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "/org/org-1/shares/chat-owned");
        assert_eq!(calls[0].1["ownerDrivenReason"], "antigravity_consumer_oauth");
        assert_eq!(calls[1].0, "/org/org-1/shares/chat-owned");
        assert_eq!(calls[1].1["ownerDrivenReason"], serde_json::Value::Null);

        sync.shutdown();
        server.abort();
    }

    #[tokio::test]
    async fn sync_share_owner_driven_reason_allows_owned_personal_cloud_and_refuses_org_cloud() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
        let cap_srv = captured.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let cap = cap_srv.clone();
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            hyper_util_compat_io(stream),
                            hyper::service::service_fn(move |req: Request<Incoming>| {
                                let cap = cap.clone();
                                async move {
                                    let path = req.uri().path().to_string();
                                    let bytes = req
                                        .into_body()
                                        .collect()
                                        .await
                                        .map(|c| c.to_bytes())
                                        .unwrap_or_default();
                                    let body: serde_json::Value =
                                        serde_json::from_slice(&bytes).unwrap_or_default();
                                    cap.lock().unwrap().push((path.clone(), body.clone()));
                                    let chat_id = path.rsplit('/').next().unwrap_or_default();
                                    let reason = body
                                        .get("ownerDrivenReason")
                                        .cloned()
                                        .unwrap_or(serde_json::Value::Null);
                                    Ok::<_, hyper::Error>(json_resp(
                                        StatusCode::OK,
                                        serde_json::json!({
                                            "share": {
                                                "chatId": chat_id,
                                                "rootChatId": chat_id,
                                                "orgId": "org-1",
                                                "ownerUserId": "u-owner",
                                                "hostDeviceId": "cloud-vm-1",
                                                "hostKind": "personal_cloud",
                                                "title": "Personal Cloud",
                                                "orgRole": "viewer",
                                                "localTerminalOptIn": false,
                                                "localWriteOptIn": false,
                                                "ownerOnlyApprovals": true,
                                                "frozen": false,
                                                "aclVersion": 2,
                                                "updatedAt": 2000,
                                                "role": "owner",
                                                "members": [],
                                                "supportsControlGrants": true,
                                                "ownerDrivenReason": reason
                                            }
                                        }),
                                    ))
                                }
                            }),
                        )
                        .await;
                });
            }
        });

        let edge = EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("laptop-owner")
            .with_org(Some("org-1".into()));
        let sync = OrgSync::new(WorkspaceScope::Synced, Some(edge), "laptop-owner".into());

        let mut owned_pc = test_share("chat-pc-owned", ShareRole::Owner, false);
        owned_pc.host_device_id = "cloud-vm-1".into();
        owned_pc.host_kind = SessionHostKind::PersonalCloud;

        let mut viewer_pc = test_share("chat-pc-viewer", ShareRole::Viewer, false);
        viewer_pc.host_device_id = "cloud-vm-2".into();
        viewer_pc.host_kind = SessionHostKind::PersonalCloud;

        let mut owned_org_cloud = test_share("chat-org-cloud", ShareRole::Owner, false);
        owned_org_cloud.host_device_id = "org-cloud-vm-1".into();
        owned_org_cloud.host_kind = SessionHostKind::OrgCloud;

        let mut owned_org_cloud_local_id =
            test_share("chat-org-cloud-local", ShareRole::Owner, false);
        owned_org_cloud_local_id.host_device_id = "laptop-owner".into();
        owned_org_cloud_local_id.host_kind = SessionHostKind::OrgCloud;

        let mut owned_remote_local = test_share("chat-local-remote", ShareRole::Owner, false);
        owned_remote_local.host_device_id = "other-laptop".into();
        owned_remote_local.host_kind = SessionHostKind::Local;

        sync.seed_shares_for_test(vec![
            owned_pc,
            viewer_pc,
            owned_org_cloud,
            owned_org_cloud_local_id,
            owned_remote_local,
        ]);

        // Viewer PersonalCloud, OrgCloud (remote or local host_device_id), and remote Local MUST be ignored.
        sync.sync_share_owner_driven_reason("chat-pc-viewer", Some("codex_consumer_oauth".into()));
        sync.sync_share_owner_driven_reason("chat-org-cloud", Some("codex_consumer_oauth".into()));
        sync.sync_share_owner_driven_reason(
            "chat-org-cloud-local",
            Some("codex_consumer_oauth".into()),
        );
        sync.sync_share_owner_driven_reason(
            "chat-local-remote",
            Some("codex_consumer_oauth".into()),
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            captured.lock().unwrap().is_empty(),
            "non-owner, org cloud, and remote local shares must be refused: {:?}",
            captured.lock().unwrap()
        );

        // Owned PersonalCloud share invoked from owner's desktop syncs set and clear!
        sync.sync_share_owner_driven_reason("chat-pc-owned", Some("codex_consumer_oauth".into()));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if sync
                    .direct_share_for("chat-pc-owned")
                    .and_then(|s| s.owner_driven_reason)
                    .as_deref()
                    == Some("codex_consumer_oauth")
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owned PersonalCloud ownerDrivenReason set should sync");

        sync.sync_share_owner_driven_reason("chat-pc-owned", None);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if sync
                    .direct_share_for("chat-pc-owned")
                    .is_some_and(|s| s.owner_driven_reason.is_none())
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owned PersonalCloud ownerDrivenReason clear should sync");

        let calls = captured.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "/org/org-1/shares/chat-pc-owned");
        assert_eq!(calls[0].1["ownerDrivenReason"], "codex_consumer_oauth");
        assert_eq!(calls[1].0, "/org/org-1/shares/chat-pc-owned");
        assert_eq!(calls[1].1["ownerDrivenReason"], serde_json::Value::Null);

        sync.shutdown();
        server.abort();
    }

    fn json_resp(status: StatusCode, body: serde_json::Value) -> Response<Full<Bytes>> {
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap()
    }

    #[tokio::test]
    async fn sync_share_archived_and_delete_share_on_chat_delete_and_reconcile_work() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::<(String, String, serde_json::Value)>::new()));
        let requests_srv = requests.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let requests = requests_srv.clone();
                tokio::spawn(async move {
                    let io = hyper_util_compat_io(stream);
                    let service = service_fn(move |req: Request<Incoming>| {
                        let requests = requests.clone();
                        async move {
                            let method = req.method().as_str().to_string();
                            let uri = req.uri().to_string();
                            let body_bytes = req
                                .into_body()
                                .collect()
                                .await
                                .map(|b| b.to_bytes())
                                .unwrap_or_default();
                            let body_json: serde_json::Value =
                                serde_json::from_slice(&body_bytes).unwrap_or(serde_json::Value::Null);
                            requests.lock().unwrap().push((method.clone(), uri.clone(), body_json.clone()));

                            if method == "PUT" {
                                let chat_id = uri.rsplit('/').next().unwrap_or("c1").to_string();
                                let archived = body_json
                                    .get("archived")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                                let mut share = test_share(&chat_id, ShareRole::Owner, false);
                                share.archived = archived;
                                share.acl_version = 2;
                                let payload = serde_json::json!({ "share": share }).to_string();
                                return Ok::<_, hyper::Error>(
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .header("content-type", "application/json")
                                        .body(Full::new(Bytes::from(payload)))
                                        .unwrap(),
                                );
                            }
                            let payload = serde_json::json!({ "ok": true, "aclVersion": 3 }).to_string();
                            Ok::<_, hyper::Error>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(payload)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, service).await;
                });
            }
        });

        let mut edge = EdgeConfig::with_static_token(format!("http://{addr}"), "test-token");
        edge.org_id = Some("org-1".into());
        let org = OrgSync::new(WorkspaceScope::Synced, Some(edge), "dev-1".into());

        // 1. sync_share_archived updates owned share and skips non-owner share.
        let owned = test_share("chat-owned", ShareRole::Owner, false);
        let guest = test_share("chat-guest", ShareRole::Driver, false);
        org.seed_shares_for_test(vec![owned.clone(), guest.clone()]);
        org.sync_share_archived("chat-guest", true);
        org.sync_share_archived("chat-owned", true);

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if org
                    .direct_share_for("chat-owned")
                    .is_some_and(|s| s.archived)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("owned share archived synced via PUT");

        assert!(
            requests
                .lock()
                .unwrap()
                .iter()
                .any(|(m, u, b)| m == "PUT" && u == "/org/org-1/shares/chat-owned" && b["archived"] == true)
        );
        assert!(
            !requests
                .lock()
                .unwrap()
                .iter()
                .any(|(_, u, _)| u.contains("chat-guest"))
        );

        // 2. delete_share_on_chat_delete for child chat & owned root cleans inbox, visits, and children.
        org.note_share_child("child-1", "chat-owned");
        org.apply_inbox_hello(
            "org-1".into(),
            vec![
                OrgNotification {
                    id: "n-root".into(),
                    recipient_user_id: "u-owner".into(),
                    kind: "comment_mention".into(),
                    chat_id: Some("chat-owned".into()),
                    actor_user_id: "u-guest".into(),
                    payload: serde_json::json!({}),
                    created_at: 10,
                    read_at: None,
                },
                OrgNotification {
                    id: "n-child".into(),
                    recipient_user_id: "u-owner".into(),
                    kind: "comment_mention".into(),
                    chat_id: Some("child-1".into()),
                    actor_user_id: "u-guest".into(),
                    payload: serde_json::json!({}),
                    created_at: 20,
                    read_at: None,
                },
            ],
            2,
            vec![
                ChatVisitCursor {
                    chat_id: "chat-owned".into(),
                    user_id: "u-owner".into(),
                    last_visited_at: 100,
                    last_message_id: None,
                    last_comment_seq: 1,
                    last_reaction_seq: 0,
                    updated_at: 100,
                },
                ChatVisitCursor {
                    chat_id: "child-1".into(),
                    user_id: "u-owner".into(),
                    last_visited_at: 100,
                    last_message_id: None,
                    last_comment_seq: 1,
                    last_reaction_seq: 0,
                    updated_at: 100,
                },
            ],
        );

        let mut removals = org.subscribe_share_removals();
        org.delete_share_on_chat_delete("child-1", &[]);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if requests.lock().unwrap().iter().any(|(m, u, _)| {
                    m == "DELETE"
                        && u == "/org/org-1/shares/children/child-1?reason=chat_deleted&purgeRoom=1"
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("child chat deletion sent DELETE /shares/children/{childId}");
        assert!(
            org.inbox_feed_snapshot()
                .notifications
                .iter()
                .all(|n| n.chat_id.as_deref() != Some("child-1"))
        );

        org.note_share_child("child-2", "chat-owned");
        org.delete_share_on_chat_delete("chat-owned", &["child-2".into()]);
        let ev = removals.recv().await.unwrap();
        assert_eq!(ev.chat_id, "chat-owned");
        assert_eq!(ev.reason.as_deref(), Some("chat_deleted"));
        assert_eq!(ev.child_chat_ids, vec!["child-2".to_string()]);
        assert!(org.direct_share_for("chat-owned").is_none());
        assert!(org.inbox_feed_snapshot().notifications.is_empty());
        assert!(org.inbox_feed_snapshot().visits.is_empty());

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if requests.lock().unwrap().iter().any(|(m, u, _)| {
                    m == "DELETE"
                        && u == "/org/org-1/shares/chat-owned?reason=chat_deleted&purgeRoom=1"
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("root share deletion sent DELETE /shares/{chatId}?reason=chat_deleted&purgeRoom=1");

        // 3. Reconnect/snapshot reconciliation syncs archived & deletes tombstoned owned shares.
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(tmp.path()).unwrap());
        let ws = crate::workspace_host::WorkspaceHost::open(
            store,
            crate::workspace_host::WorkspaceHostConfig {
                device_id: "dev-1".into(),
                device_name: "Test".into(),
                platform: "macos".into(),
                org_id: "org-1".into(),
                user_id: "u-owner".into(),
                edge: None,
                local_only: true,
            },
        )
        .unwrap();
        ws.create_chat("reconcile-del", None, Some("dev-1"), None, None)
            .unwrap();
        ws.delete_chat("reconcile-del").unwrap();
        ws.create_chat("reconcile-arch", None, Some("dev-1"), None, None)
            .unwrap();
        ws.set_chat_archived("reconcile-arch", true).unwrap();
        org.set_workspace(ws);

        requests.lock().unwrap().clear();
        org.seed_shares_for_test(vec![
            test_share("reconcile-del", ShareRole::Owner, false),
            test_share("reconcile-arch", ShareRole::Owner, false),
        ]);

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let reqs = requests.lock().unwrap();
                let saw_del = reqs.iter().any(|(m, u, _)| {
                    m == "DELETE"
                        && u == "/org/org-1/shares/reconcile-del?reason=chat_deleted&purgeRoom=1"
                });
                let saw_arch = reqs.iter().any(|(m, u, b)| {
                    m == "PUT" && u == "/org/org-1/shares/reconcile-arch" && b["archived"] == true
                });
                if saw_del && saw_arch {
                    break;
                }
                drop(reqs);
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("reconciliation synced deleted & archived owned shares");

        org.shutdown();
        server.abort();
    }

    struct TokioIo<T>(T);

    fn hyper_util_compat_io(
        stream: tokio::net::TcpStream,
    ) -> TokioIo<tokio::net::TcpStream> {
        TokioIo(stream)
    }

    impl hyper::rt::Read for TokioIo<tokio::net::TcpStream> {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            mut buf: hyper::rt::ReadBufCursor<'_>,
        ) -> std::task::Poll<Result<(), std::io::Error>> {
            let n = unsafe {
                let mut tbuf = tokio::io::ReadBuf::uninit(buf.as_mut());
                match tokio::io::AsyncRead::poll_read(std::pin::Pin::new(&mut self.0), cx, &mut tbuf)
                {
                    std::task::Poll::Ready(Ok(())) => tbuf.filled().len(),
                    std::task::Poll::Ready(Err(e)) => return std::task::Poll::Ready(Err(e)),
                    std::task::Poll::Pending => return std::task::Poll::Pending,
                }
            };
            unsafe {
                buf.advance(n);
            }
            std::task::Poll::Ready(Ok(()))
        }
    }

    impl hyper::rt::Write for TokioIo<tokio::net::TcpStream> {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<Result<usize, std::io::Error>> {
            tokio::io::AsyncWrite::poll_write(std::pin::Pin::new(&mut self.0), cx, buf)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), std::io::Error>> {
            tokio::io::AsyncWrite::poll_flush(std::pin::Pin::new(&mut self.0), cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), std::io::Error>> {
            tokio::io::AsyncWrite::poll_shutdown(std::pin::Pin::new(&mut self.0), cx)
        }
    }
}
