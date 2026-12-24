use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use tokio_util::sync::CancellationToken;
use cielon_doc::RegistryDoc;
use cielon_proto::{Chat, ChatConfig, SidebarPinChange, SidebarSectionChange};

use crate::attachments::{self, AttachmentCache};
use crate::auth::TokenProvider;
use crate::catalog::{self, HarnessInfo, ModelInfo};
use crate::config::{AuthTokens, ClientConfig, Credentials};
use crate::connectivity::{
    Connectivity, ConnectivityState, ConnectivityTracker, RawConnectivity, SendState,
};
use crate::demo::DemoHost;
use crate::error::{ClientError, Result};
use crate::events::{ClientEvent, ClientListener, EventPump};
use crate::live::LiveBackend;
use crate::rpc::{FolderListing, ProgressFn, QUEUED_ATTACHMENTS_MIN, RepoRef, capability};
use crate::session::{HostCapabilities, OutgoingAttachment, RoomState, SessionCore, SessionHandle};
use crate::workspace::{SearchHit, WorkspaceSnapshot, WorkspaceStore};
use crate::{lock, now_ms, read, write};

const ATTACHMENT_CACHE_BYTES: usize = 48 * 1024 * 1024;
const TICK: Duration = Duration::from_secs(1);
pub const WARM_SESSION_CAP: usize = 6;
const SUSPENSION_CUTS_SOCKETS: std::time::Duration = std::time::Duration::from_secs(8);
pub const PRELOAD_CAP: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTarget {
    Project { space_id: String },
    Projectless { device_id: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewSession {
    pub target: SessionTarget,
    pub config: Option<ChatConfig>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    pub title: Option<String>,
}

pub(crate) enum Backend {
    Demo(Arc<DemoHost>),
    Live(Box<LiveBackend>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShareVersionState {
    pub(crate) max_acl_version: u64,
    pub(crate) removed: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct MultiplayerState {
    pub(crate) shares: HashMap<String, cielon_proto::ShareSummary>,
    pub(crate) share_versions: HashMap<String, ShareVersionState>,
    pub(crate) share_removal_reasons: HashMap<String, String>,
    pub(crate) control_grants: HashMap<String, HashMap<String, cielon_proto::ControlGrant>>,
    pub(crate) org_id: Option<String>,
    pub(crate) revocation_epoch: Option<u64>,
    pub(crate) shared_chats: Vec<cielon_proto::SharedChatItem>,
    pub(crate) org_policies: cielon_proto::OrgPolicies,
    pub(crate) org_features: cielon_proto::OrgFeatures,
    pub(crate) shared_feed_state: cielon_proto::SubscriptionState,
    pub(crate) shared_feed_error: Option<String>,
}

impl MultiplayerState {
    pub(crate) fn new(credentials: &Credentials) -> Self {
        let shared_feed_state = if credentials.is_demo() || credentials.org_id().trim().is_empty()
        {
            cielon_proto::SubscriptionState::Ready
        } else {
            cielon_proto::SubscriptionState::Loading
        };
        let org_id = Some(credentials.org_id().trim().to_owned()).filter(|s| !s.is_empty());
        Self {
            shares: HashMap::new(),
            share_versions: HashMap::new(),
            share_removal_reasons: HashMap::new(),
            control_grants: HashMap::new(),
            org_id,
            revocation_epoch: None,
            shared_chats: Vec::new(),
            org_policies: cielon_proto::OrgPolicies::default(),
            org_features: cielon_proto::OrgFeatures::default(),
            shared_feed_state,
            shared_feed_error: None,
        }
    }

    pub(crate) fn reset_for_org_or_epoch(&mut self, org_id: &str, revocation_epoch: u64) -> bool {
        let next_org = (!org_id.trim().is_empty()).then(|| org_id.trim().to_owned());
        let org_changed = match (&self.org_id, &next_org) {
            (Some(prev), Some(next)) => prev != next,
            _ => false,
        };
        let epoch_changed = self
            .revocation_epoch
            .is_some_and(|prev| prev != revocation_epoch);
        if let Some(org) = next_org {
            self.org_id = Some(org);
        }
        self.revocation_epoch = Some(revocation_epoch);
        if org_changed || epoch_changed {
            self.shares.clear();
            self.share_versions.clear();
            self.control_grants.clear();
            if org_changed {
                self.share_removal_reasons.clear();
            }
            return true;
        }
        false
    }

    pub(crate) fn clear_shares(&mut self) -> bool {
        let had = !self.shares.is_empty()
            || !self.share_versions.is_empty()
            || !self.control_grants.is_empty();
        for chat_id in self.shares.keys() {
            self.share_removal_reasons
                .entry(chat_id.clone())
                .or_insert_with(|| "access_revoked".to_owned());
        }
        self.shares.clear();
        self.share_versions.clear();
        self.control_grants.clear();
        self.revocation_epoch = None;
        had
    }

    pub(crate) fn upsert_share(&mut self, share: cielon_proto::ShareSummary) -> bool {
        if let Some(&seen) = self.share_versions.get(&share.chat_id)
            && (share.acl_version < seen.max_acl_version
                || (seen.removed && share.acl_version <= seen.max_acl_version))
        {
            return false;
        }
        self.share_versions.insert(
            share.chat_id.clone(),
            ShareVersionState {
                max_acl_version: share.acl_version,
                removed: false,
            },
        );
        self.share_removal_reasons.remove(&share.chat_id);
        let prev = self.shares.insert(share.chat_id.clone(), share.clone());
        prev.as_ref() != Some(&share)
    }

    #[cfg(test)]
    pub(crate) fn remove_share(&mut self, chat_id: &str, acl_version: Option<u64>) -> bool {
        self.remove_share_with_reason(chat_id, acl_version, None, &[])
    }

    pub(crate) fn remove_share_with_reason(
        &mut self,
        chat_id: &str,
        acl_version: Option<u64>,
        reason: Option<&str>,
        child_chat_ids: &[String],
    ) -> bool {
        let existing_max = self
            .share_versions
            .get(chat_id)
            .map(|v| v.max_acl_version)
            .or_else(|| self.shares.get(chat_id).map(|s| s.acl_version));
        if let Some(version) = acl_version {
            if existing_max.is_some_and(|max| version < max) {
                return false;
            }
            self.share_versions.insert(
                chat_id.to_owned(),
                ShareVersionState {
                    max_acl_version: version,
                    removed: true,
                },
            );
        } else {
            self.share_versions.insert(
                chat_id.to_owned(),
                ShareVersionState {
                    max_acl_version: existing_max.unwrap_or(0),
                    removed: true,
                },
            );
        }
        let normalized_reason = match reason {
            Some("chat_deleted") => "chat_deleted".to_owned(),
            _ => "access_revoked".to_owned(),
        };
        let reason_changed = self
            .share_removal_reasons
            .insert(chat_id.to_owned(), normalized_reason.clone())
            .as_deref()
            != Some(normalized_reason.as_str());
        let mut removed = self.shares.remove(chat_id).is_some();
        if removed {
            self.control_grants.remove(chat_id);
        }
        for child_id in child_chat_ids {
            if child_id.is_empty() {
                continue;
            }
            self.share_removal_reasons
                .insert(child_id.clone(), normalized_reason.clone());
            if self.shares.remove(child_id).is_some() {
                removed = true;
            }
            self.control_grants.remove(child_id);
        }
        removed || reason_changed || !child_chat_ids.is_empty()
    }

    pub(crate) fn replace_shares(&mut self, shares: Vec<cielon_proto::ShareSummary>) -> bool {
        let prev_shares = std::mem::take(&mut self.shares);
        let mut seen_in_snapshot = HashSet::with_capacity(shares.len());
        let mut next_shares = HashMap::with_capacity(shares.len());
        for share in shares {
            let chat_id = share.chat_id.clone();
            seen_in_snapshot.insert(chat_id.clone());
            match self.share_versions.get(&chat_id).copied() {
                Some(seen) if seen.removed && share.acl_version <= seen.max_acl_version => {
                    continue;
                }
                Some(seen) if !seen.removed && share.acl_version < seen.max_acl_version => {
                    if let Some(existing) = prev_shares
                        .get(&chat_id)
                        .filter(|e| e.acl_version >= share.acl_version)
                    {
                        next_shares.insert(chat_id, existing.clone());
                        continue;
                    }
                    self.share_versions.insert(
                        chat_id.clone(),
                        ShareVersionState {
                            max_acl_version: share.acl_version,
                            removed: false,
                        },
                    );
                    next_shares.insert(chat_id, share);
                }
                _ => {
                    self.share_versions.insert(
                        chat_id.clone(),
                        ShareVersionState {
                            max_acl_version: share.acl_version,
                            removed: false,
                        },
                    );
                    next_shares.insert(chat_id, share);
                }
            }
        }
        for (chat_id, existing) in &prev_shares {
            if !seen_in_snapshot.contains(chat_id) {
                let max_acl_version = self
                    .share_versions
                    .get(chat_id)
                    .map_or(existing.acl_version, |v| {
                        v.max_acl_version.max(existing.acl_version)
                    });
                self.share_versions.insert(
                    chat_id.clone(),
                    ShareVersionState {
                        max_acl_version,
                        removed: true,
                    },
                );
                self.share_removal_reasons
                    .entry(chat_id.clone())
                    .or_insert_with(|| "access_revoked".to_owned());
            }
        }
        for chat_id in next_shares.keys() {
            self.share_removal_reasons.remove(chat_id);
        }
        let changed = prev_shares != next_shares;
        self.shares = next_shares;
        self.control_grants
            .retain(|chat_id, _| self.shares.contains_key(chat_id));
        changed
    }

    pub(crate) fn merge_control_grants(
        &mut self,
        chat_id: &str,
        grants: Vec<cielon_proto::ControlGrant>,
    ) -> bool {
        let mut changed = false;
        let by_id = self.control_grants.entry(chat_id.to_owned()).or_default();
        for grant in grants {
            let id = grant.id.clone();
            if let Some(merged) = cielon_proto::merge_control_grant(by_id.get(&id), grant) {
                by_id.insert(id, merged);
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn active_control_grant_for(
        &self,
        chat_id: &str,
        user_id: &str,
        now_ms: i64,
    ) -> Option<cielon_proto::ControlGrant> {
        if user_id.trim().is_empty() {
            return None;
        }
        let share = self.shares.get(chat_id)?;
        if share.frozen
            || share.archived
            || !share.supports_control_grants
            || share.owner_driven_reason.is_some()
        {
            return None;
        }
        self.control_grants
            .get(chat_id)?
            .values()
            .filter(|grant| grant.requester_user_id == user_id && grant.is_active_at(now_ms))
            .max_by(|a, b| a.watermark().cmp(&b.watermark()).then_with(|| a.id.cmp(&b.id)))
            .cloned()
    }

    pub(crate) fn has_active_control_grant_for(
        &self,
        chat_id: &str,
        user_id: &str,
        now_ms: i64,
    ) -> bool {
        self.active_control_grant_for(chat_id, user_id, now_ms)
            .is_some()
    }

    pub(crate) fn control_grants_for(&self, chat_id: &str) -> Vec<cielon_proto::ControlGrant> {
        let mut out: Vec<_> = self
            .control_grants
            .get(chat_id)
            .map(|by_id| by_id.values().cloned().collect())
            .unwrap_or_default();
        out.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub(crate) fn supports_control_grants(&self, chat_id: &str) -> bool {
        self.shares
            .get(chat_id)
            .is_some_and(|share| share.supports_control_grants)
    }

    pub(crate) fn owner_driven_reason(&self, chat_id: &str) -> Option<String> {
        self.shares
            .get(chat_id)
            .and_then(|share| share.owner_driven_reason.clone())
    }

    pub(crate) fn rebuild_items(&mut self, user_id: &str, workspace: &WorkspaceSnapshot) {
        let current_user = (!user_id.trim().is_empty()).then_some(user_id);
        let mut items: Vec<cielon_proto::SharedChatItem> = self
            .shares
            .values()
            .filter(|share| {
                let role = share.effective_role(current_user);
                !(share.archived && role != cielon_proto::ShareRole::Owner)
            })
            .map(|share| {
                let device_name = workspace
                    .device(&share.host_device_id)
                    .map(|d| d.name.clone());
                let mut item =
                    cielon_proto::SharedChatItem::from_share(share, current_user, device_name);
                if let Some(row) = workspace.session(&share.chat_id) {
                    item.status = serde_json::to_value(row.indicator)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned));
                    item.last_activity_at = item.last_activity_at.max(row.last_activity_ms);
                }
                item
            })
            .collect();
        items.sort_by(|a, b| {
            b.last_activity_at
                .cmp(&a.last_activity_at)
                .then_with(|| a.chat_id.cmp(&b.chat_id))
        });
        self.shared_chats = items;
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedChatMeta {
    pub(crate) device_id: String,
    pub(crate) cwd: Option<String>,
    pub(crate) config: Option<ChatConfig>,
    pub(crate) room_gen: u32,
    pub(crate) has_messages: bool,
    pub(crate) title: Option<String>,
    pub(crate) share_role: cielon_proto::ShareRole,
    pub(crate) host_kind: cielon_proto::SessionHostKind,
    pub(crate) frozen: bool,
    pub(crate) archived: bool,
    pub(crate) supports_control_grants: bool,
    pub(crate) owner_driven_reason: Option<String>,
    pub(crate) has_active_control_grant: bool,
    pub(crate) teammate_share: bool,
}

impl ResolvedChatMeta {
    pub(crate) fn is_read_only(&self) -> bool {
        if self.frozen {
            return true;
        }
        if self.archived && self.share_role != cielon_proto::ShareRole::Owner {
            return true;
        }
        if !self.share_role.is_read_only() {
            return false;
        }
        !(self.owner_driven_reason.is_none()
            && self.supports_control_grants
            && self.has_active_control_grant)
    }
}

#[derive(Default)]
struct TeardownTracker {
    active: Mutex<HashMap<String, usize>>,
    done: Condvar,
}

struct TeardownGuard {
    tracker: Arc<TeardownTracker>,
    chat_id: String,
}

impl Drop for TeardownGuard {
    fn drop(&mut self) {
        let mut active = lock(&self.tracker.active);
        if let Some(count) = active.get_mut(&self.chat_id) {
            *count -= 1;
            if *count == 0 {
                active.remove(&self.chat_id);
            }
        }
        self.tracker.done.notify_all();
    }
}

impl TeardownTracker {
    fn begin(self: &Arc<Self>, chat_id: &str) -> TeardownGuard {
        *lock(&self.active).entry(chat_id.to_owned()).or_insert(0) += 1;
        TeardownGuard {
            tracker: self.clone(),
            chat_id: chat_id.to_owned(),
        }
    }

    fn wait_chat(&self, chat_id: &str) {
        let mut active = lock(&self.active);
        while active.get(chat_id).copied().unwrap_or(0) > 0 {
            active = self
                .done
                .wait(active)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn wait_all(&self) {
        let mut active = lock(&self.active);
        while !active.is_empty() {
            active = self
                .done
                .wait(active)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

pub(crate) struct ClientInner {
    pub(crate) config: ClientConfig,
    pub(crate) credentials: Credentials,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) sync_env: cielon_sync::SyncEnv,
    pub(crate) events: Arc<EventPump>,
    pub(crate) workspace: WorkspaceStore,
    pub(crate) tokens: TokenProvider,
    pub(crate) attachment_cache: AttachmentCache,
    backend: OnceLock<Backend>,
    sessions: Mutex<HashMap<String, Arc<SessionCore>>>,
    teardowns: Arc<TeardownTracker>,
    pub(crate) cancel: CancellationToken,
    connectivity_tracker: Mutex<ConnectivityTracker>,
    connectivity: RwLock<Connectivity>,
    path_online: AtomicBool,
    path_report: tokio::sync::watch::Sender<Option<bool>>,
    started_at: tokio::time::Instant,
    foreground: AtomicBool,
    synced: AtomicBool,
    pub(crate) harness_catalogs: Mutex<HashMap<String, Vec<HarnessInfo>>>,
    pub(crate) cloud_repos: Mutex<HashMap<String, crate::cloud::CloudRepoRef>>,
    pub(crate) cloud_stages: Mutex<crate::cloud_stage::CloudStages>,
    pub(crate) remote_terminals: cielon_term_link::remote::RemoteTerminals,
    pub(crate) terminals_wake: Arc<tokio::sync::Notify>,
    backgrounded_at: Mutex<Option<std::time::Instant>>,
    pub(crate) multiplayer: RwLock<MultiplayerState>,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ClientInner {
    pub(crate) fn backend(&self) -> &Backend {
        self.backend.get().expect("backend initialized")
    }

    pub(crate) fn demo(&self) -> Option<&Arc<DemoHost>> {
        match self.backend() {
            Backend::Demo(demo) => Some(demo),
            Backend::Live(_) => None,
        }
    }

    pub(crate) fn is_demo(&self) -> bool {
        self.demo().is_some()
    }

    pub(crate) fn live(&self) -> Option<&LiveBackend> {
        match self.backend.get()? {
            Backend::Live(live) => Some(live),
            Backend::Demo(_) => None,
        }
    }

    pub(crate) fn session_core(&self, chat_id: &str) -> Option<Arc<SessionCore>> {
        lock(&self.sessions).get(chat_id).cloned()
    }

    pub(crate) fn cores(&self) -> Vec<Arc<SessionCore>> {
        lock(&self.sessions).values().cloned().collect()
    }

    pub(crate) fn network_online(&self) -> bool {
        self.path_online.load(Ordering::Acquire)
    }

    pub(crate) fn is_foreground(&self) -> bool {
        self.foreground.load(Ordering::Acquire)
    }

    pub(crate) fn recompute_workspace(self: &Arc<Self>) {
        let send_states: HashMap<String, SendState> = self
            .cores()
            .iter()
            .filter_map(|core| core.send_state().map(|s| (core.chat_id.clone(), s)))
            .collect();
        let synced = self.synced.load(Ordering::Acquire);
        if let Some(revision) =
            self.workspace
                .recompute(&self.config.device_id, &send_states, synced)
        {
            let ws = self.workspace.snapshot();
            write(&self.multiplayer).rebuild_items(self.credentials.user_id(), &ws);
            self.events.workspace(revision);
            for core in self.cores() {
                core.refresh();
            }
        }
    }

    pub(crate) fn notify_multiplayer_changed(self: &Arc<Self>) {
        let ws = self.workspace.snapshot();
        write(&self.multiplayer).rebuild_items(self.credentials.user_id(), &ws);
        let revision = self.workspace.bump_revision();
        self.events.workspace(revision);
        for core in self.cores() {
            core.ensure_room_if_client(self);
            core.refresh();
        }
    }

    pub(crate) fn is_shared_chat(&self, chat_id: &str) -> bool {
        read(&self.multiplayer).shares.contains_key(chat_id)
    }

    pub(crate) fn share_removal_reason(&self, chat_id: &str) -> Option<String> {
        read(&self.multiplayer)
            .share_removal_reasons
            .get(chat_id)
            .cloned()
    }

    pub(crate) fn share_supports_control_grants(&self, chat_id: &str) -> bool {
        read(&self.multiplayer).supports_control_grants(chat_id)
    }

    pub(crate) fn share_owner_driven_reason(&self, chat_id: &str) -> Option<String> {
        read(&self.multiplayer).owner_driven_reason(chat_id)
    }

    pub(crate) fn active_control_grant(&self, chat_id: &str) -> Option<cielon_proto::ControlGrant> {
        read(&self.multiplayer).active_control_grant_for(
            chat_id,
            self.credentials.user_id(),
            now_ms(),
        )
    }

    pub(crate) fn control_grants(&self, chat_id: &str) -> Vec<cielon_proto::ControlGrant> {
        read(&self.multiplayer).control_grants_for(chat_id)
    }

    pub(crate) fn merge_control_grants(
        self: &Arc<Self>,
        chat_id: &str,
        grants: Vec<cielon_proto::ControlGrant>,
    ) -> bool {
        let changed = write(&self.multiplayer).merge_control_grants(chat_id, grants);
        if changed {
            self.notify_multiplayer_changed();
        }
        changed
    }

    fn resolve_fork_host(
        &self,
        meta: &ResolvedChatMeta,
        target: &cielon_proto::ForkTarget,
    ) -> Result<String> {
        match target {
            cielon_proto::ForkTarget::LocalSpace { space_id, .. } => {
                let (state, _) = self.workspace.state();
                state
                    .spaces
                    .iter()
                    .find(|s| s.id == *space_id)
                    .map(|s| s.device_id.clone())
                    .ok_or_else(|| ClientError::NotFound(space_id.clone()))
            }
            cielon_proto::ForkTarget::Cloud { .. } => {
                let ws = self.workspace.snapshot();
                if ws
                    .device(&meta.device_id)
                    .is_some_and(|d| d.online && d.is_execution_host)
                {
                    return Ok(meta.device_id.clone());
                }
                if let Some(dev) = ws.devices.iter().find(|d| {
                    d.online
                        && d.is_execution_host
                        && !cielon_proto::is_cloud_device(&d.id, "")
                }) {
                    return Ok(dev.id.clone());
                }
                if let Some(dev) = ws
                    .devices
                    .iter()
                    .find(|d| d.online && d.is_execution_host)
                {
                    return Ok(dev.id.clone());
                }
                if !meta.device_id.is_empty() {
                    return Ok(meta.device_id.clone());
                }
                Err(ClientError::HostUnavailable(
                    "no execution host available to fork chat".into(),
                ))
            }
        }
    }

    pub(crate) fn handle_org_event(self: &Arc<Self>, event: cielon_sync::OrgRoomEvent) {
        use cielon_proto::SubscriptionState;
        use cielon_sync::OrgRoomEvent;
        // Read live.org before acquiring self.multiplayer to match sync_org_from_client lock order.
        let removed_acl_version = match &event {
            OrgRoomEvent::ShareRemove { chat_id, .. } => self
                .live()
                .and_then(|live| live.org_removed_share_version(chat_id)),
            _ => None,
        };
        let mut changed = false;
        {
            let mut mp = write(&self.multiplayer);
            match event {
                OrgRoomEvent::Hello {
                    org_id,
                    policies,
                    features,
                    shares,
                    revocation_epoch,
                    ..
                } => {
                    mp.reset_for_org_or_epoch(&org_id, revocation_epoch);
                    mp.replace_shares(shares);
                    mp.org_policies = policies;
                    mp.org_features = features;
                    mp.shared_feed_state = SubscriptionState::Ready;
                    mp.shared_feed_error = None;
                    changed = true;
                }
                OrgRoomEvent::PolicyUpdate(policies) => {
                    if mp.org_policies != policies {
                        mp.org_policies = policies;
                        changed = true;
                    }
                }
                OrgRoomEvent::ShareUpsert(share) => {
                    changed = mp.upsert_share(share);
                }
                OrgRoomEvent::ShareRemove {
                    chat_id,
                    reason,
                    child_chat_ids,
                } => {
                    changed = mp.remove_share_with_reason(
                        &chat_id,
                        removed_acl_version,
                        reason.as_deref(),
                        &child_chat_ids,
                    );
                }
                OrgRoomEvent::MemberRevoked { user_id, .. } => {
                    let self_uid = self.credentials.user_id();
                    if user_id == self_uid || user_id.is_empty() {
                        mp.clear_shares();
                        mp.org_features = cielon_proto::OrgFeatures::default();
                        mp.shared_feed_state = SubscriptionState::Failed;
                        mp.shared_feed_error = Some("membership_revoked".into());
                        changed = true;
                    } else {
                        for share in mp.shares.values_mut() {
                            let before = share.members.len();
                            share.members.retain(|m| m.user_id != user_id);
                            if share.members.len() != before {
                                changed = true;
                            }
                        }
                        for grants in mp.control_grants.values_mut() {
                            let before = grants.len();
                            grants.retain(|_, g| g.requester_user_id != user_id);
                            if grants.len() != before {
                                changed = true;
                            }
                        }
                    }
                }
                OrgRoomEvent::AuthRejected => {
                    mp.clear_shares();
                    mp.org_features = cielon_proto::OrgFeatures::default();
                    mp.shared_feed_state = SubscriptionState::Failed;
                    mp.shared_feed_error = Some("auth_rejected".into());
                    changed = true;
                }
                OrgRoomEvent::StateChanged { state, error } => {
                    let cleared = if state == SubscriptionState::Failed {
                        let had = mp.clear_shares();
                        let reset_features = mp.org_features != cielon_proto::OrgFeatures::default();
                        mp.org_features = cielon_proto::OrgFeatures::default();
                        had || reset_features
                    } else {
                        false
                    };
                    if mp.shared_feed_state != state || mp.shared_feed_error != error || cleared {
                        mp.shared_feed_state = state;
                        mp.shared_feed_error = error;
                        changed = true;
                    }
                }
                OrgRoomEvent::Disconnected => {
                    if mp.shared_feed_state != SubscriptionState::Failed
                        && mp.shared_feed_state != SubscriptionState::Disconnected
                    {
                        mp.shared_feed_state = SubscriptionState::Disconnected;
                        changed = true;
                    }
                }
                OrgRoomEvent::Connected
                | OrgRoomEvent::Notification(_)
                | OrgRoomEvent::NotificationsSync(_)
                | OrgRoomEvent::VisitUpdate(_)
                | OrgRoomEvent::SigningKeyUpdated(_)
                | OrgRoomEvent::CatalogUpdated { .. } => {}
            }
        }
        if changed {
            self.notify_multiplayer_changed();
        }
    }

    pub(crate) fn sync_org_from_client(self: &Arc<Self>, org: &cielon_sync::OrgClient) {
        let (state, error) = org.state();
        let org_id = org.org_id();
        let epoch = org.revocation_epoch();
        let shares = if state == cielon_proto::SubscriptionState::Failed {
            Vec::new()
        } else {
            org.shares()
        };
        let policies = org.policies();
        let features = org.features();
        {
            let mut mp = write(&self.multiplayer);
            mp.reset_for_org_or_epoch(&org_id, epoch);
            if state == cielon_proto::SubscriptionState::Failed {
                mp.clear_shares();
                mp.org_features = cielon_proto::OrgFeatures::default();
            } else {
                mp.replace_shares(shares);
                mp.org_features = features;
            }
            mp.org_policies = policies;
            mp.shared_feed_state = state;
            mp.shared_feed_error = error;
        }
        self.notify_multiplayer_changed();
    }

    pub(crate) fn resolve_chat_meta(&self, chat_id: &str) -> Option<ResolvedChatMeta> {
        let chat = self.workspace.chat(chat_id);
        let mp = read(&self.multiplayer);
        let share = mp.shares.get(chat_id).cloned();
        let now = now_ms();
        let current_user = (!self.credentials.user_id().trim().is_empty())
            .then_some(self.credentials.user_id());
        let has_active_grant = |share_chat_id: &str| {
            current_user.is_some_and(|uid| mp.has_active_control_grant_for(share_chat_id, uid, now))
        };
        match (chat, share) {
            (Some(chat), Some(share)) => {
                let device_id = if chat.device_id.is_empty() {
                    share.host_device_id.clone()
                } else {
                    chat.device_id
                };
                let title = chat
                    .title
                    .filter(|t| !t.trim().is_empty())
                    .or_else(|| (!share.title.trim().is_empty()).then_some(share.title.clone()));
                Some(ResolvedChatMeta {
                    device_id,
                    cwd: chat.cwd,
                    config: chat.config,
                    room_gen: chat.room_gen.unwrap_or(1),
                    has_messages: chat.last_message_at.is_some(),
                    title,
                    share_role: share.effective_role(current_user),
                    host_kind: share.host_kind,
                    frozen: share.frozen,
                    archived: chat.archived || share.archived,
                    supports_control_grants: share.supports_control_grants,
                    owner_driven_reason: share.owner_driven_reason.clone(),
                    has_active_control_grant: has_active_grant(&share.chat_id),
                    teammate_share: false,
                })
            }
            (Some(chat), None) => {
                let parent_share = chat
                    .parent_chat_id
                    .as_deref()
                    .and_then(|parent| mp.shares.get(parent));
                let host_kind = if let Some(parent_share) = parent_share {
                    parent_share.host_kind
                } else if cielon_proto::is_org_cloud_device(&chat.device_id) {
                    cielon_proto::SessionHostKind::OrgCloud
                } else if cielon_proto::is_cloud_device(&chat.device_id, "") {
                    cielon_proto::SessionHostKind::PersonalCloud
                } else {
                    cielon_proto::SessionHostKind::Local
                };
                let (
                    share_role,
                    frozen,
                    parent_archived,
                    supports_control_grants,
                    owner_driven_reason,
                    has_active_control_grant,
                ) = match parent_share {
                    Some(parent_share) => (
                        parent_share.effective_role(current_user),
                        parent_share.frozen,
                        parent_share.archived,
                        parent_share.supports_control_grants,
                        parent_share.owner_driven_reason.clone(),
                        has_active_grant(&parent_share.chat_id),
                    ),
                    None => (cielon_proto::ShareRole::Owner, false, false, false, None, false),
                };
                Some(ResolvedChatMeta {
                    device_id: chat.device_id,
                    cwd: chat.cwd,
                    config: chat.config,
                    room_gen: chat.room_gen.unwrap_or(1),
                    has_messages: chat.last_message_at.is_some(),
                    title: chat.title.filter(|t| !t.trim().is_empty()),
                    share_role,
                    host_kind,
                    frozen,
                    archived: chat.archived || parent_archived,
                    supports_control_grants,
                    owner_driven_reason,
                    has_active_control_grant,
                    teammate_share: false,
                })
            }
            (None, Some(share)) => Some(ResolvedChatMeta {
                device_id: share.host_device_id.clone(),
                cwd: None,
                config: None,
                room_gen: 2,
                has_messages: true,
                title: (!share.title.trim().is_empty()).then_some(share.title.clone()),
                share_role: share.effective_role(current_user),
                host_kind: share.host_kind,
                frozen: share.frozen,
                archived: share.archived,
                supports_control_grants: share.supports_control_grants,
                owner_driven_reason: share.owner_driven_reason.clone(),
                has_active_control_grant: has_active_grant(&share.chat_id),
                teammate_share: true,
            }),
            (None, None) => None,
        }
    }

    pub(crate) fn after_registry_write(self: &Arc<Self>) {
        if let Backend::Live(live) = self.backend() {
            live.registry_written();
        }
        self.recompute_workspace();
    }

    pub(crate) fn registry_changed(self: &Arc<Self>) {
        let Some(live) = self.live() else { return };
        let posture = live.registry_posture();
        if posture.synced {
            self.synced.store(true, Ordering::Release);
            match self
                .workspace
                .mutate(|doc| doc.reconcile_sidebar_pins(true))
            {
                Ok(true) => live.registry_written(),
                Ok(false) => {}
                Err(err) => tracing::warn!(error = %err, "sidebar pin reconcile failed"),
            }
        }
        live.mark_registry_dirty();
        if let Some(presence) = live.presence() {
            self.adopt_presence(live, presence);
        }
        self.recompute_connectivity();
        self.recompute_workspace();
        self.reconcile_change_request_watches();
        for core in self.cores() {
            core.ensure_room(self);
            core.refresh_relay(self);
        }
    }

    pub(crate) fn path_gate(&self) -> crate::live::path_gate::PathGate {
        crate::live::path_gate::PathGate::new(self.path_report.subscribe(), self.started_at)
    }

    pub(crate) fn presence_fresh(&self, device: &str) -> bool {
        self.workspace
            .presence()
            .get(device)
            .is_some_and(|at| now_ms() - at < crate::connectivity::PRESENCE_FRESH_MS)
    }

    pub(crate) fn presence_changed(self: &Arc<Self>) {
        let Some(live) = self.live() else { return };
        if let Some(presence) = live.presence() {
            self.adopt_presence(live, presence);
        }
        self.recompute_workspace();
    }

    fn adopt_presence(&self, live: &LiveBackend, presence: HashMap<String, i64>) {
        let back = newly_fresh(&self.workspace.presence(), &presence, now_ms());
        self.workspace.replace_presence(presence);
        for device in &back {
            live.relay.peer_alive(device);
        }
    }

    pub(crate) fn connectivity_changed(self: &Arc<Self>) {
        self.recompute_connectivity();
    }

    pub(crate) fn reconcile_change_request_watches(self: &Arc<Self>) {
        let Some(live) = self.live() else { return };
        if !self.foreground.load(Ordering::Acquire) {
            live.relay.stop_watches();
            return;
        }
        let (state, _) = self.workspace.state();
        let targets = state
            .chats
            .iter()
            .filter(|c| !c.archived && c.parent_chat_id.is_none())
            .filter_map(|c| {
                let source = c.source_context.as_ref()?;
                let branch = source.branch.trim();
                (!branch.is_empty() && !source.repo_root.is_empty()).then(|| {
                    crate::live::relay::WatchKey {
                        device_id: c.device_id.clone(),
                        cwd: source.repo_root.clone(),
                        branch: branch.to_owned(),
                    }
                })
            })
            .collect();
        live.relay.reconcile_watches(self, targets);
    }

    pub(crate) fn nudge_host(self: &Arc<Self>, chat_id: &str) {
        let Some(live) = self.live() else { return };
        if let Err(err) = live
            .store
            .schedule_sync_job(chat_id, crate::live::delivery::JOB)
        {
            tracing::warn!(chat = %chat_id, error = %err, "host wake persistence failed");
        }
        live.delivery_wake.notify_one();
    }

    pub(crate) fn resume_delivery(self: &Arc<Self>, chat_id: &str) -> Result<SessionHandle> {
        Client {
            inner: self.clone(),
        }
        .open_session(chat_id)
    }

    pub(crate) fn registry_write<R>(
        self: &Arc<Self>,
        f: impl FnOnce(&mut RegistryDoc) -> std::result::Result<R, cielon_doc::DocError>,
    ) -> Result<R> {
        let result = self.workspace.mutate(f)?;
        self.after_registry_write();
        Ok(result)
    }

    pub(crate) fn mark_seen(self: &Arc<Self>, chat_id: &str) {
        let _ = self.registry_write(|doc| doc.set_chat_seen(chat_id, Utc::now()));
    }

    pub(crate) fn recompute_connectivity(self: &Arc<Self>) {
        let raw = match self.live() {
            None => RawConnectivity {
                path_offline: !self.network_online(),
                registry_connected: true,
                registry_retry_at_ms: None,
                last_failure: None,
                chat_rooms: Vec::new(),
            },
            Some(live) => {
                let posture = live.registry_posture();
                RawConnectivity {
                    path_offline: !self.network_online(),
                    registry_connected: posture.connected,
                    registry_retry_at_ms: posture.retry_at_ms,
                    last_failure: posture.last_failure,
                    chat_rooms: self
                        .cores()
                        .iter()
                        .filter_map(|core| {
                            let room = core.room()?;
                            Some((core.chat_id.clone(), room.connected(), room.retry_at_ms()))
                        })
                        .collect(),
                }
            }
        };
        let next = lock(&self.connectivity_tracker).compute(&raw, now_ms());
        let changed = {
            let mut current = write(&self.connectivity);
            if *current == next {
                false
            } else {
                *current = next.clone();
                true
            }
        };
        if changed {
            self.events.ordered(ClientEvent::ConnectivityChanged(next));
            for core in self.cores() {
                core.refresh();
            }
            if let Some(demo) = self.demo()
                && self.network_online()
            {
                demo.network_recovered();
            }
        }
    }

    pub(crate) fn connectivity(&self) -> Connectivity {
        read(&self.connectivity).clone()
    }

    pub(crate) fn chat_delivery_degraded(&self, chat_id: &str) -> bool {
        let connectivity = self.connectivity();
        if connectivity.state == ConnectivityState::Offline {
            return true;
        }
        if connectivity.degraded_chats.iter().any(|c| c == chat_id) {
            return true;
        }
        if !matches!(
            connectivity.state,
            ConnectivityState::Connected | ConnectivityState::Disabled
        ) {
            return true;
        }
        self.workspace
            .snapshot()
            .session(chat_id)
            .is_some_and(|row| !row.device_online)
    }

    pub(crate) fn room_state(&self, chat_id: &str) -> RoomState {
        let connectivity = self.connectivity();
        let degraded = connectivity.degraded_chats.iter().any(|c| c == chat_id);
        match self.session_core(chat_id).and_then(|core| core.room()) {
            Some(room) => RoomState {
                connected: room.connected(),
                retry_at_ms: room.retry_at_ms().or(connectivity.retry_at_ms),
                degraded,
            },
            None => RoomState {
                connected: connectivity.state != ConnectivityState::Offline,
                retry_at_ms: connectivity.retry_at_ms,
                degraded,
            },
        }
    }

    pub(crate) fn host_capabilities(
        &self,
        device_id: &str,
        harness: Option<&str>,
    ) -> HostCapabilities {
        let workspace = self.workspace.snapshot();
        let Some(device) = workspace.device(device_id) else {
            return HostCapabilities::default();
        };
        let has = |cap: &str| device.capabilities.iter().any(|c| c == cap);
        let mid_turn_steering = harness.and_then(|harness| {
            lock(&self.harness_catalogs)
                .get(device_id)
                .and_then(|list| list.iter().find(|h| h.id == harness))
                .and_then(HarnessInfo::mid_turn_steering)
        });
        HostCapabilities {
            message_queue: has(capability::MESSAGE_QUEUE_V1),
            queue_actions: has(capability::MESSAGE_QUEUE_ACTIONS_V1),
            queue_attachments: has(capability::MESSAGE_QUEUE_ATTACHMENTS_V1),
            clean_attachment_text: has(capability::MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1),
            queue_edit_lease: has(capability::MESSAGE_QUEUE_EDIT_LEASE_V1),
            queued_attachments: device
                .version
                .as_deref()
                .and_then(cielon_proto::version_triple)
                .is_some_and(|v| v >= QUEUED_ATTACHMENTS_MIN),
            mid_turn_steering,
            provider_switch: has(capability::PROVIDER_SWITCH_V1),
            attachment_store: has(capability::ATTACHMENT_STORE_V1),
        }
    }

    pub(crate) fn stage_attachments(
        &self,
        chat_id: &str,
        device_id: &str,
        attachments: &[OutgoingAttachment],
        via_store: bool,
    ) -> Result<Vec<String>> {
        if let Some(too_big) = attachments
            .iter()
            .find(|a| a.data.len() > attachments::MAX_ATTACHMENT_BYTES)
        {
            return Err(ClientError::InvalidArgument(format!(
                "{} is larger than 24 MB",
                too_big.name
            )));
        }
        attachments
            .iter()
            .map(|attachment| {
                let upload_id = crate::new_id();
                let name = attachments::upload_file_name(&attachment.name);
                let reference = attachments::pending_ref(&upload_id, &name);
                if let Some(live) = self.live() {
                    let meta = crate::live::escort::StashMeta {
                        upload_id: upload_id.clone(),
                        chat_id: chat_id.to_owned(),
                        host_device_id: device_id.to_owned(),
                        name: name.clone(),
                        created_at_ms: now_ms(),
                        message_id: None,
                        via_store,
                    };
                    live.escorts
                        .stash(&meta, &attachment.data)
                        .map_err(|e| ClientError::Storage(e.to_string()))?;
                }
                self.attachment_cache
                    .put(device_id, &reference, Arc::new(attachment.data.clone()));
                Ok(reference)
            })
            .collect()
    }

    pub(crate) fn after_command(self: &Arc<Self>, core: &Arc<SessionCore>, has_attachments: bool) {
        match self.backend() {
            Backend::Demo(demo) => demo.on_command(&core.chat_id),
            Backend::Live(live) => {
                if has_attachments {
                    live.escorts.respawn_chat(self, &core.chat_id);
                }
                live.delivery_wake.notify_one();
            }
        }
    }

    pub(crate) async fn host_rpc(
        self: &Arc<Self>,
        device_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        match self.backend() {
            Backend::Demo(demo) => demo.host_rpc(device_id, method, params).await,
            Backend::Live(live) => live.relay.call(device_id, method, params).await,
        }
    }

    pub(crate) async fn host_subscribe(
        self: &Arc<Self>,
        device_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<crate::host_stream::HostStream> {
        match self.backend() {
            Backend::Demo(demo) => demo.host_subscribe(device_id, method, params).await,
            Backend::Live(live) => live
                .relay
                .subscribe(device_id, method, params)
                .await
                .map(crate::host_stream::HostStream::Live),
        }
    }

    pub(crate) fn kick_room(&self, chat_id: &str) {
        if let Some(room) = self.session_core(chat_id).and_then(|c| c.room()) {
            room.redial();
        }
        if let Some(live) = self.live() {
            live.kick();
        }
    }

    pub(crate) fn evict_sessions(&self) {
        let evicted: Vec<(Arc<SessionCore>, TeardownGuard)> = {
            let mut sessions = lock(&self.sessions);
            let mut idle: Vec<(i64, String)> = sessions
                .values()
                .filter(|core| {
                    !core.view_attached() && !core.has_pending_sends() && !core.snapshot().streaming
                })
                .map(|core| (core.touched_ms(), core.chat_id.clone()))
                .collect();
            if idle.len() <= WARM_SESSION_CAP {
                return;
            }
            idle.sort();
            let excess = idle.len() - WARM_SESSION_CAP;
            idle.into_iter()
                .take(excess)
                .filter_map(|(_, chat_id)| {
                    tracing::debug!(chat = %chat_id, "evicting warm session");
                    sessions.remove(&chat_id).map(|core| {
                        let guard = self.teardowns.begin(&chat_id);
                        (core, guard)
                    })
                })
                .collect()
        };
        if !evicted.is_empty() {
            self.runtime.spawn_blocking(move || {
                for (core, guard) in evicted {
                    drop(core);
                    drop(guard);
                }
            });
        }
    }

    fn tick(self: &Arc<Self>) {
        if let Some(live) = self.live() {
            if let Some(presence) = live.presence() {
                self.adopt_presence(live, presence);
            }
            let peers_known = self
                .workspace
                .snapshot()
                .devices
                .iter()
                .any(|d| d.is_execution_host);
            live.check_registry_liveness(peers_known);
        }
        self.recompute_connectivity();
        self.recompute_workspace();
        for core in self.cores() {
            let read_only_changed = self
                .resolve_chat_meta(&core.chat_id)
                .is_some_and(|meta| meta.is_read_only() != core.snapshot().read_only);
            if core.has_pending_sends() || read_only_changed {
                core.refresh();
            }
            core.refresh_relay(self);
            if core.view_attached() {
                core.recompute_composer(self);
            }
        }
        self.follow_cloud_stages();
    }

    pub(crate) fn cloud_machine_updating(&self, device_id: &str) -> bool {
        lock(&self.cloud_stages).updating(device_id)
    }

    pub(crate) fn cloud_machine_slow(&self, device_id: &str) -> bool {
        lock(&self.cloud_stages).slow(device_id)
    }

    pub(crate) fn cloud_store_restored(&self, device_id: &str, now: i64) -> Option<i64> {
        lock(&self.cloud_stages).restored(device_id, now)
    }

    fn restored_dismissed_path(&self) -> std::path::PathBuf {
        self.config.data_dir.join("cloud-restored-dismissed.json")
    }

    fn load_restored_dismissed(&self) {
        let Ok(bytes) = std::fs::read(self.restored_dismissed_path()) else {
            return;
        };
        if let Ok(dismissed) = serde_json::from_slice(&bytes) {
            lock(&self.cloud_stages).load_dismissed(dismissed);
        }
    }

    pub(crate) fn dismiss_cloud_store_restored(&self, device_id: &str) {
        let Some(kept) = lock(&self.cloud_stages).dismiss_restored(device_id) else {
            return;
        };
        if let Ok(json) = serde_json::to_vec(&kept)
            && let Err(error) = std::fs::write(self.restored_dismissed_path(), json)
        {
            tracing::debug!(%error, "dismissed restore note not kept");
        }
        let workspace = self.workspace.snapshot();
        for core in self.cores() {
            if workspace
                .session(&core.chat_id)
                .is_some_and(|row| row.device_id == device_id)
            {
                core.schedule_refresh();
            }
        }
    }

    pub(crate) fn glance_cloud_sessions(self: &Arc<Self>) {
        if self.live().is_none() || !lock(&self.cloud_stages).wants_glance(crate::now_ms()) {
            return;
        }
        let client = Client {
            inner: self.clone(),
        };
        self.runtime.spawn(async move {
            let read = client.cloud_sessions().await;
            lock(&client.inner.cloud_stages).read_done(None);
            if let Err(err) = read {
                tracing::debug!(error = %err, "Cloud session list not read");
            }
        });
    }

    fn follow_cloud_stages(self: &Arc<Self>) {
        if self.live().is_none() {
            return;
        }
        let workspace = self.workspace.snapshot();
        let waits: Vec<crate::cloud_stage::MachineWait> = self
            .cores()
            .iter()
            .filter_map(|core| {
                let sent_at_ms = core.oldest_pending_send_ms()?;
                let row = workspace.session(&core.chat_id)?;
                cielon_proto::is_cloud_device(&row.device_id, "").then(|| {
                    crate::cloud_stage::MachineWait {
                        chat_id: core.chat_id.clone(),
                        device_id: row.device_id.clone(),
                        sent_at_ms,
                        booting: !workspace.device(&row.device_id).is_some_and(|d| d.online),
                    }
                })
            })
            .collect();
        drop(workspace);
        if !lock(&self.cloud_stages).wants_read(&waits, crate::now_ms()) {
            return;
        }
        let client = Client {
            inner: self.clone(),
        };
        self.runtime.spawn(async move {
            let read = client.cloud_sessions().await;
            lock(&client.inner.cloud_stages).read_done(None);
            if let Err(err) = read {
                tracing::debug!(error = %err, "Cloud session list not read");
            }
        });
    }

    pub(crate) fn note_cloud_sessions(&self, sessions: &cielon_proto::CloudSessions) {
        if !lock(&self.cloud_stages).record(Some(sessions)) {
            return;
        }
        let workspace = self.workspace.snapshot();
        for core in self.cores() {
            let on_cloud = workspace
                .session(&core.chat_id)
                .is_some_and(|row| cielon_proto::is_cloud_device(&row.device_id, ""));
            if on_cloud {
                core.schedule_refresh();
            }
        }
    }
}

#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<ClientInner>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("device_id", &self.inner.config.device_id)
            .field("demo", &self.inner.is_demo())
            .finish()
    }
}

impl Client {
    pub async fn voice_transport(
        &self,
        device_id: &str,
    ) -> Result<Arc<cielon_voice_session::RpcTransport>> {
        let live = self.inner.live().ok_or_else(|| {
            ClientError::Unsupported("remote voice requires a connected account".into())
        })?;
        live.relay.voice_transport(device_id).await
    }
    pub fn voice_cancellation(&self) -> CancellationToken {
        self.inner.cancel.child_token()
    }

    pub fn new(
        config: ClientConfig,
        credentials: Credentials,
        listener: Arc<dyn ClientListener>,
    ) -> Result<Self> {
        Self::new_with_runtime(
            config,
            credentials,
            listener,
            crate::runtime::handle(),
            cielon_sync::SyncEnv::production(),
        )
    }

    pub fn new_with_runtime(
        config: ClientConfig,
        credentials: Credentials,
        listener: Arc<dyn ClientListener>,
        runtime: tokio::runtime::Handle,
        sync_env: cielon_sync::SyncEnv,
    ) -> Result<Self> {
        if config.device_id.trim().is_empty() {
            return Err(ClientError::InvalidArgument("device_id is required".into()));
        }
        let events = EventPump::new(listener);
        let tokens = TokenProvider::new(&credentials, config.edge_base(), events.clone());
        let (mut registry, store) = if credentials.is_demo() {
            let mut registry = RegistryDoc::new(config.device_id.clone());
            registry.set_local_only(true);
            (registry, None)
        } else {
            let (store, registry) = LiveBackend::open(&config.data_dir, &config.device_id)?;
            (registry, Some(store))
        };
        {
            let env = sync_env.clone();
            registry.set_clock(Arc::new(move || env.wall_ms()));
        }
        let started_at = {
            let _guard = runtime.enter();
            sync_env.now()
        };
        let inner = Arc::new(ClientInner {
            workspace: WorkspaceStore::new(registry),
            events: events.clone(),
            tokens,
            attachment_cache: AttachmentCache::new(ATTACHMENT_CACHE_BYTES),
            backend: OnceLock::new(),
            sessions: Mutex::new(HashMap::new()),
            teardowns: Arc::new(TeardownTracker::default()),
            cancel: CancellationToken::new(),
            connectivity_tracker: Mutex::new(ConnectivityTracker::default()),
            connectivity: RwLock::new(Connectivity {
                state: if credentials.is_demo() {
                    ConnectivityState::Connected
                } else {
                    ConnectivityState::Reconnecting
                },
                ..Default::default()
            }),
            path_online: AtomicBool::new(true),
            path_report: tokio::sync::watch::Sender::new(None),
            started_at,
            foreground: AtomicBool::new(true),
            synced: AtomicBool::new(false),
            harness_catalogs: Mutex::new(HashMap::new()),
            cloud_repos: Mutex::new(HashMap::new()),
            cloud_stages: Mutex::new(Default::default()),
            remote_terminals: Default::default(),
            terminals_wake: Arc::new(tokio::sync::Notify::new()),
            backgrounded_at: Mutex::new(None),
            multiplayer: RwLock::new(MultiplayerState::new(&credentials)),
            credentials: credentials.clone(),
            config,
            runtime,
            sync_env,
        });
        let backend = match &credentials {
            Credentials::Demo(options) => {
                let demo = DemoHost::new(&inner, options.clone());
                demo.seed(&inner)?;
                inner.synced.store(true, Ordering::Release);
                Backend::Demo(demo)
            }
            _ => Backend::Live(Box::new({
                crate::crash::install_panic_hook(&inner.config.data_dir, &inner.config.device_id);
                let initial_bearer = match &credentials {
                    Credentials::Native { .. } => None,
                    Credentials::WorkOs { tokens, .. } => Some(tokens.access_token.clone()),
                    Credentials::Dev { user_id, org_id } => Some(if org_id.is_empty() {
                        user_id.clone()
                    } else {
                        format!("{user_id}@{org_id}")
                    }),
                    Credentials::Demo(_) => None,
                };
                crate::crash::maybe_spawn_startup_upload_on(
                    &inner.runtime,
                    inner.config.data_dir.clone(),
                    inner.config.edge_base().to_owned(),
                    initial_bearer,
                );
                catalog::DiskCatalog::new(&inner.config.data_dir).warm_labels();
                inner.load_restored_dismissed();
                LiveBackend::new(
                    &inner,
                    store.ok_or_else(|| ClientError::Internal("docs store missing".into()))?,
                )
            })),
        };
        let _ = inner.backend.set(backend);
        events.start_on(&inner.runtime, inner.cancel.clone());
        inner.recompute_workspace();
        match inner.backend() {
            Backend::Demo(demo) => demo.start(&inner, inner.cancel.clone()),
            Backend::Live(live) => {
                live.start(&inner);
                inner.recompute_connectivity();
            }
        }
        if !inner.is_demo() {
            inner.sync_env.signals.set_resting(false);
        }
        let ticker = Arc::downgrade(&inner);
        let cancel = inner.cancel.clone();
        inner.runtime.spawn(async move {
            let mut interval = tokio::time::interval(TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = interval.tick() => {}
                }
                let Some(inner) = ticker.upgrade() else {
                    return;
                };
                if inner.foreground.load(Ordering::Acquire) {
                    inner.tick();
                }
            }
        });
        Ok(Self { inner })
    }

    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.inner.runtime
    }

    pub fn sync_env(&self) -> &cielon_sync::SyncEnv {
        &self.inner.sync_env
    }

    pub fn config(&self) -> &ClientConfig {
        &self.inner.config
    }

    pub fn is_demo(&self) -> bool {
        self.inner.is_demo()
    }

    pub fn device_id(&self) -> &str {
        &self.inner.config.device_id
    }

    pub fn user_id(&self) -> &str {
        self.inner.credentials.user_id()
    }

    pub fn org_id(&self) -> &str {
        self.inner.credentials.org_id()
    }

    pub fn shutdown(&self) {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.stop(),
            Backend::Live(live) => {
                live.flush_registry(&self.inner);
                live.stop();
            }
        }
        self.inner.cancel.cancel();
        let drained: Vec<Arc<SessionCore>> = lock(&self.inner.sessions)
            .drain()
            .map(|(_, core)| core)
            .collect();
        for core in drained {
            core.close_room();
            drop(core);
        }
        self.inner.teardowns.wait_all();
        self.inner.attachment_cache.clear();
    }

    pub fn update_tokens(&self, tokens: AuthTokens) {
        self.inner.tokens.update_tokens(tokens);
    }

    pub fn workspace(&self) -> Arc<WorkspaceSnapshot> {
        self.inner.workspace.snapshot()
    }

    pub fn shared_chats(&self) -> Vec<cielon_proto::SharedChatItem> {
        read(&self.inner.multiplayer).shared_chats.clone()
    }

    pub fn share_supports_control_grants(&self, chat_id: &str) -> bool {
        self.inner.share_supports_control_grants(chat_id)
    }

    pub fn share_owner_driven_reason(&self, chat_id: &str) -> Option<String> {
        self.inner.share_owner_driven_reason(chat_id)
    }

    pub fn active_control_grant(&self, chat_id: &str) -> Option<cielon_proto::ControlGrant> {
        self.inner.active_control_grant(chat_id)
    }

    pub fn control_grants(&self, chat_id: &str) -> Vec<cielon_proto::ControlGrant> {
        self.inner.control_grants(chat_id)
    }

    pub fn merge_control_grants(
        &self,
        chat_id: &str,
        grants: Vec<cielon_proto::ControlGrant>,
    ) -> bool {
        self.inner.merge_control_grants(chat_id, grants)
    }

    pub fn shared_feed_state(&self) -> cielon_proto::SubscriptionState {
        read(&self.inner.multiplayer).shared_feed_state
    }

    pub fn org_policies(&self) -> cielon_proto::OrgPolicies {
        read(&self.inner.multiplayer).org_policies.clone()
    }

    pub fn org_features(&self) -> cielon_proto::OrgFeatures {
        read(&self.inner.multiplayer).org_features.clone()
    }

    pub async fn fork_chat(
        &self,
        source_chat_id: &str,
        target: cielon_proto::ForkTarget,
        at_message_id: Option<String>,
    ) -> Result<cielon_proto::ForkChatResult> {
        let source_chat_id = source_chat_id.trim();
        if source_chat_id.is_empty() {
            return Err(ClientError::InvalidArgument(
                "source_chat_id is required".into(),
            ));
        }
        if let Some(demo) = self.inner.demo() {
            return demo.fork_chat(source_chat_id, &target, at_message_id.as_deref());
        }
        let meta = self
            .inner
            .resolve_chat_meta(source_chat_id)
            .ok_or_else(|| ClientError::NotFound(source_chat_id.to_owned()))?;
        let host_device_id = self.inner.resolve_fork_host(&meta, &target)?;
        let params = cielon_proto::ForkChatParams {
            source_chat_id: source_chat_id.to_owned(),
            at_message_id,
            target,
            title: None,
        };
        let params_json =
            serde_json::to_value(params).map_err(|e| ClientError::Internal(e.to_string()))?;
        let reply = self
            .inner
            .host_rpc(&host_device_id, cielon_rpc::methods::FORK_CHAT, params_json)
            .await?;
        let result: cielon_proto::ForkChatResult =
            serde_json::from_value(reply).map_err(|e| ClientError::HostError(e.to_string()))?;
        if self.inner.workspace.chat(&result.chat_id).is_none() {
            let _ = self
                .inner
                .registry_write(|doc| doc.upsert_chat(&result.chat));
        }
        Ok(result)
    }

    pub fn connectivity(&self) -> Connectivity {
        self.inner.connectivity()
    }

    pub fn session_config(&self, chat_id: &str) -> Option<ChatConfig> {
        self.inner.resolve_chat_meta(chat_id).and_then(|m| m.config)
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.workspace().search(query, limit)
    }

    pub fn create_session(&self, new: NewSession) -> Result<String> {
        let (state, _) = self.inner.workspace.state();
        let id = crate::new_id();
        let now = Utc::now();
        let (device_id, space_id, cwd) = match &new.target {
            SessionTarget::Project { space_id } => {
                let space = state
                    .spaces
                    .iter()
                    .find(|s| &s.id == space_id)
                    .ok_or_else(|| ClientError::NotFound(space_id.clone()))?;
                (
                    space.device_id.clone(),
                    Some(space.id.clone()),
                    new.cwd.clone().unwrap_or_else(|| space.path.clone()),
                )
            }
            SessionTarget::Projectless { device_id } => {
                let host = state
                    .devices
                    .iter()
                    .find(|d| &d.id == device_id)
                    .ok_or_else(|| ClientError::NotFound(device_id.clone()))?;
                if matches!(host.platform.as_str(), "ios" | "android" | "ipados") {
                    return Err(ClientError::InvalidArgument(
                        "that device can't host sessions".into(),
                    ));
                }
                let cwd = if host
                    .capabilities
                    .iter()
                    .any(|c| c == crate::rpc::capability::PROJECTLESS_SCRATCH_V1)
                {
                    cielon_proto::projectless::scratch_cwd(&id, now)
                } else {
                    "~".to_owned()
                };
                (device_id.clone(), None, cwd)
            }
        };
        let chat = Chat {
            id,
            device_id,
            title: new.title.filter(|t| !t.trim().is_empty()),
            archived: false,
            cwd: Some(cwd),
            branch: new.branch,
            checkout_id: None,
            source_context: None,
            config: new.config,
            last_message_preview: None,
            last_message_at: None,
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id,
            last_seen_at: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            api_usage: None,
            kind: Default::default(),
            navigator: None,
            sleep: None,
        };
        let id = chat.id.clone();
        self.inner.registry_write(|doc| doc.upsert_chat(&chat))?;
        Ok(id)
    }

    pub fn create_side_chat(&self, parent_id: &str) -> Result<String> {
        let parent = self
            .inner
            .workspace
            .chat(parent_id)
            .ok_or_else(|| ClientError::NotFound(parent_id.to_owned()))?;
        let root = parent.parent_chat_id.clone().unwrap_or_else(|| parent.id.clone());
        let mut chat = parent;
        chat.id = crate::new_id();
        chat.parent_chat_id = Some(root);
        chat.title = None;
        chat.archived = false;
        chat.created_at = Utc::now();
        chat.last_message_at = None;
        chat.last_message_preview = None;
        chat.last_seen_at = None;
        chat.harness_session_id = None;
        chat.harness_session_cwd = None;
        chat.harness_session_harness = None;
        chat.room_gen = Some(2);
        let id = chat.id.clone();
        self.inner.registry_write(|doc| doc.upsert_chat(&chat))?;
        Ok(id)
    }

    pub async fn fork_side_chat(&self, source_id: &str) -> Result<String> {
        let source = self
            .inner
            .workspace
            .chat(source_id)
            .ok_or_else(|| ClientError::NotFound(source_id.to_owned()))?;
        let parent = source.parent_chat_id.clone().unwrap_or_else(|| source.id.clone());
        let chat_id = crate::new_id();
        let reply = self
            .inner
            .host_rpc(
                &source.device_id,
                cielon_rpc::methods::FORK_SIDE_CHAT,
                serde_json::json!({
                    "chatId": chat_id,
                    "sourceChatId": source.id,
                    "parentChatId": parent,
                }),
            )
            .await?;
        match serde_json::from_value::<Chat>(reply) {
            Ok(chat) => {
                if self.inner.workspace.chat(&chat.id).is_none() {
                    self.inner.registry_write(|doc| doc.upsert_chat(&chat))?;
                }
                Ok(chat.id)
            }
            Err(_) => Ok(chat_id),
        }
    }

    fn chat_write(
        &self,
        chat_id: &str,
        f: impl FnOnce(&mut RegistryDoc) -> std::result::Result<bool, cielon_doc::DocError>,
    ) -> Result<()> {
        if self.inner.registry_write(f)? {
            Ok(())
        } else {
            Err(ClientError::NotFound(chat_id.to_owned()))
        }
    }

    fn is_non_owner_shared_chat(&self, chat_id: &str) -> bool {
        if self.inner.workspace.chat(chat_id).is_some() {
            return false;
        }
        let current_user = (!self.inner.credentials.user_id().trim().is_empty())
            .then_some(self.inner.credentials.user_id());
        read(&self.inner.multiplayer)
            .shares
            .get(chat_id)
            .is_some_and(|s| s.effective_role(current_user) != cielon_proto::ShareRole::Owner)
    }

    fn is_owned_direct_share(&self, chat_id: &str) -> bool {
        let current_user = (!self.inner.credentials.user_id().trim().is_empty())
            .then_some(self.inner.credentials.user_id());
        read(&self.inner.multiplayer)
            .shares
            .get(chat_id)
            .is_some_and(|s| s.effective_role(current_user) == cielon_proto::ShareRole::Owner)
    }

    fn has_owned_ancestor_share(&self, chat_id: &str, chats: &[Chat]) -> bool {
        let mut cur = chat_id;
        let mut seen = HashSet::new();
        for _ in 0..16 {
            if !seen.insert(cur) {
                break;
            }
            let Some(parent) = chats
                .iter()
                .find(|c| c.id == cur)
                .and_then(|c| c.parent_chat_id.as_deref())
            else {
                break;
            };
            if self.is_owned_direct_share(parent) {
                return true;
            }
            cur = parent;
        }
        false
    }

    fn sync_owned_share_archived(&self, chat_id: &str, archived: bool) {
        if !self.is_owned_direct_share(chat_id) {
            return;
        }
        let updated = {
            let mut mp = write(&self.inner.multiplayer);
            if let Some(share) = mp.shares.get_mut(chat_id)
                && share.archived != archived
            {
                share.archived = archived;
                true
            } else {
                false
            }
        };
        if updated {
            self.inner.notify_multiplayer_changed();
        }
        let Some(live) = self.inner.live() else {
            return;
        };
        let org_id = self.inner.credentials.org_id().trim().to_owned();
        if org_id.is_empty() {
            return;
        }
        let url = crate::live::urls::org_share(&live.edge, &org_id, chat_id);
        let client = self.clone();
        let chat_id = chat_id.to_owned();
        self.inner.runtime.spawn(async move {
            let Ok(token) = client.inner.tokens.bearer().await else {
                return;
            };
            let res = crate::auth::http()
                .put(url)
                .bearer_auth(token)
                .json(&serde_json::json!({ "archived": archived }))
                .send()
                .await;
            match res {
                Ok(resp) if resp.status().is_success() => {}
                Ok(resp) => {
                    tracing::warn!(
                        chat = %chat_id,
                        status = %resp.status(),
                        archived,
                        "org share archive sync failed"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        chat = %chat_id,
                        error = %err,
                        archived,
                        "org share archive sync request failed"
                    );
                }
            }
        });
    }

    fn delete_org_shares_on_chat_delete(
        &self,
        owned_root_shares: Vec<String>,
        deleted_child_ids: Vec<String>,
    ) {
        if owned_root_shares.is_empty() && deleted_child_ids.is_empty() {
            return;
        }
        let removed_any = {
            let mut mp = write(&self.inner.multiplayer);
            let mut changed = false;
            for root_id in &owned_root_shares {
                changed |= mp.remove_share_with_reason(
                    root_id,
                    None,
                    Some("chat_deleted"),
                    &deleted_child_ids,
                );
            }
            changed
        };
        if removed_any {
            self.inner.notify_multiplayer_changed();
        }
        let Some(live) = self.inner.live() else {
            return;
        };
        let org_id = self.inner.credentials.org_id().trim().to_owned();
        if org_id.is_empty() {
            return;
        }
        let edge = live.edge.clone();
        let client = self.clone();
        self.inner.runtime.spawn(async move {
            let Ok(token) = client.inner.tokens.bearer().await else {
                return;
            };
            for root_id in owned_root_shares {
                let url = crate::live::urls::org_share_delete(
                    &edge,
                    &org_id,
                    &root_id,
                    Some("chat_deleted"),
                    true,
                );
                if let Err(err) = crate::auth::http()
                    .delete(url)
                    .bearer_auth(&token)
                    .send()
                    .await
                {
                    tracing::warn!(chat = %root_id, error = %err, "org share delete failed");
                }
            }
            for child_id in deleted_child_ids {
                let url = crate::live::urls::org_share_child_delete(
                    &edge,
                    &org_id,
                    &child_id,
                    Some("chat_deleted"),
                    true,
                );
                if let Err(err) = crate::auth::http()
                    .delete(url)
                    .bearer_auth(&token)
                    .send()
                    .await
                {
                    tracing::warn!(child = %child_id, error = %err, "org share child delete failed");
                }
            }
        });
    }

    pub fn archive_session(&self, chat_id: &str) -> Result<()> {
        if self.is_non_owner_shared_chat(chat_id) {
            return Err(ClientError::PermissionDenied(
                "only the chat owner can archive a shared chat".into(),
            ));
        }
        self.chat_write(chat_id, |doc| doc.set_chat_archived(chat_id, true))?;
        self.sync_owned_share_archived(chat_id, true);
        Ok(())
    }

    pub fn unarchive_session(&self, chat_id: &str) -> Result<()> {
        if self.is_non_owner_shared_chat(chat_id) {
            return Err(ClientError::PermissionDenied(
                "only the chat owner can unarchive a shared chat".into(),
            ));
        }
        self.chat_write(chat_id, |doc| doc.set_chat_archived(chat_id, false))?;
        self.sync_owned_share_archived(chat_id, false);
        Ok(())
    }

    pub fn sleep_session(&self, chat_id: &str, until_ms: Option<i64>) -> Result<()> {
        let until = match until_ms {
            Some(at) => Some(
                Utc.timestamp_millis_opt(at)
                    .single()
                    .ok_or_else(|| ClientError::InvalidArgument("sleep: no such time".into()))?,
            ),
            None => None,
        };
        self.chat_write(chat_id, |doc| doc.set_chat_sleep(chat_id, until, Utc::now()))
    }

    pub async fn stop_waiting(&self, chat_id: &str) -> Result<bool> {
        let chat = self
            .inner
            .workspace
            .chat(chat_id)
            .ok_or_else(|| ClientError::NotFound(chat_id.to_owned()))?;
        let reply = self
            .inner
            .host_rpc(
                &chat.device_id,
                cielon_rpc::methods::STOP_WAITING,
                serde_json::json!({ "chatId": chat_id }),
            )
            .await?;
        Ok(reply["stopped"].as_bool().unwrap_or(false))
    }

    pub fn rename_session(&self, chat_id: &str, title: &str) -> Result<()> {
        self.chat_write(chat_id, |doc| doc.rename_chat(chat_id, title.trim()))
    }

    pub fn mark_seen(&self, chat_id: &str) {
        self.inner.mark_seen(chat_id);
    }

    pub fn set_session_config(&self, chat_id: &str, config: &ChatConfig) -> Result<()> {
        if let Some(chat) = self.inner.workspace.chat(chat_id)
            && chat
                .config
                .as_ref()
                .is_some_and(|current| current.harness != config.harness)
            && !self
                .inner
                .host_capabilities(&chat.device_id, None)
                .provider_switch
        {
            return Err(ClientError::Unsupported(
                "This chat's computer needs a newer Cielon to switch provider.".into(),
            ));
        }
        self.chat_write(chat_id, |doc| doc.set_chat_config(chat_id, config))
    }

    pub fn delete_session(&self, chat_id: &str) -> Result<()> {
        if self.is_non_owner_shared_chat(chat_id) {
            return Err(ClientError::PermissionDenied(
                "only the chat owner can delete a shared chat".into(),
            ));
        }
        let (state, _) = self.inner.workspace.state();
        let root_scope = state
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .and_then(|c| client_chat_cloud_scope(&c.device_id));
        let descendants = client_chat_descendants(&state.chats, chat_id);
        let mut cloud_targets: Vec<(String, cielon_proto::CloudScope)> = Vec::new();
        if let Some(scope) = root_scope {
            cloud_targets.push((chat_id.to_owned(), scope));
        }
        for (id, scope) in &descendants {
            if let Some(scope) = scope {
                cloud_targets.push((id.clone(), *scope));
            }
        }
        let children: Vec<String> = descendants.into_iter().map(|(id, _)| id).collect();

        let mut owned_root_shares = Vec::new();
        let mut deleted_child_ids = Vec::new();
        if self.is_owned_direct_share(chat_id) {
            owned_root_shares.push(chat_id.to_owned());
        } else if self.has_owned_ancestor_share(chat_id, &state.chats) {
            deleted_child_ids.push(chat_id.to_owned());
            deleted_child_ids.extend(children.iter().cloned());
        }
        for child in &children {
            if self.is_owned_direct_share(child) && !owned_root_shares.contains(child) {
                owned_root_shares.push(child.clone());
            }
        }

        self.chat_write(chat_id, |doc| doc.delete_chat(chat_id))?;
        for child in &children {
            if let Err(err) = self.chat_write(child, |doc| doc.delete_chat(child)) {
                tracing::warn!(chat = %child, error = %err, "deleting a deleted chat's child failed");
            }
            self.forget_local_session(child);
        }
        self.forget_local_session(chat_id);
        self.delete_org_shares_on_chat_delete(owned_root_shares, deleted_child_ids);
        if !cloud_targets.is_empty() {
            self.delete_cloud_machines(cloud_targets);
        }
        Ok(())
    }

    fn forget_local_session(&self, chat_id: &str) {
        let (core, guard) = {
            let mut sessions = lock(&self.inner.sessions);
            let core = sessions.remove(chat_id);
            let guard = self.inner.teardowns.begin(chat_id);
            (core, guard)
        };
        let store = self.inner.live().map(|live| live.store.clone());
        let chat_id = chat_id.to_owned();
        self.inner.runtime.spawn_blocking(move || {
            if let Some(core) = core {
                core.close_room();
                drop(core);
            }
            if let Some(store) = store
                && let Err(err) = store.delete_snapshot(&chat_id)
            {
                tracing::debug!(error = %err, "local chat snapshot delete failed");
            }
            drop(guard);
        });
    }

    pub async fn switch_session_ref(&self, chat_id: &str, reference: RepoRef) -> Result<()> {
        let chat = self
            .inner
            .workspace
            .chat(chat_id)
            .ok_or_else(|| ClientError::NotFound(chat_id.to_owned()))?;
        let cwd = chat
            .cwd
            .clone()
            .ok_or_else(|| ClientError::InvalidArgument("session has no working folder".into()))?;
        if let Some(worktree) = reference.worktree_path.clone() {
            if worktree != cwd {
                self.inner.registry_write(|doc| {
                    doc.set_chat_cwd(chat_id, &worktree)?;
                    doc.set_chat_branch(chat_id, &reference.name)
                })?;
            }
            return Ok(());
        }
        self.switch_ref(&chat.device_id, &cwd, &reference.name)
            .await?;
        self.inner
            .registry_write(|doc| doc.set_chat_branch(chat_id, &reference.name))?;
        Ok(())
    }

    fn pin_change(&self, change: SidebarPinChange) -> Result<()> {
        if !self.workspace().pins_ready {
            return Err(ClientError::Unsupported("pins are not synced yet".into()));
        }
        self.inner
            .registry_write(|doc| doc.change_sidebar_pin(&change))
    }

    pub fn pin_session(&self, chat_id: &str) -> Result<()> {
        let after = self
            .inner
            .workspace
            .state()
            .1
            .and_then(|p| p.pinned_session_ids.last().cloned())
            .filter(|last| last != chat_id);
        self.pin_change(SidebarPinChange::Pin {
            session_id: chat_id.to_owned(),
            after,
            before: None,
        })
    }

    pub fn pin_session_at(
        &self,
        chat_id: &str,
        after: Option<String>,
        before: Option<String>,
    ) -> Result<()> {
        self.pin_change(SidebarPinChange::Pin {
            session_id: chat_id.to_owned(),
            after,
            before,
        })
    }

    pub fn unpin_session(&self, chat_id: &str) -> Result<()> {
        self.pin_change(SidebarPinChange::Unpin {
            session_id: chat_id.to_owned(),
        })
    }

    pub fn move_pin(
        &self,
        chat_id: &str,
        after: Option<String>,
        before: Option<String>,
    ) -> Result<()> {
        self.pin_change(SidebarPinChange::Move {
            session_id: chat_id.to_owned(),
            after,
            before,
        })
    }

    fn section_change(&self, change: SidebarSectionChange) -> Result<()> {
        self.pin_change(SidebarPinChange::Section { change })
    }

    pub fn create_section(&self, name: &str) -> Result<String> {
        let id = crate::new_id();
        self.section_change(SidebarSectionChange::Create {
            id: id.clone(),
            name: name.trim().to_owned(),
        })?;
        Ok(id)
    }

    pub fn rename_section(&self, section_id: &str, name: &str) -> Result<()> {
        self.section_change(SidebarSectionChange::Rename {
            id: section_id.to_owned(),
            name: name.trim().to_owned(),
        })
    }

    pub fn delete_section(&self, section_id: &str) -> Result<()> {
        self.section_change(SidebarSectionChange::Delete {
            id: section_id.to_owned(),
        })
    }

    pub fn set_section_collapsed(&self, section_id: &str, collapsed: bool) -> Result<()> {
        self.section_change(SidebarSectionChange::Collapse {
            id: section_id.to_owned(),
            collapsed,
        })
    }

    pub fn assign_section(&self, chat_id: &str, section_id: Option<String>) -> Result<()> {
        self.place_session(chat_id, section_id, None, None)
    }

    pub fn place_session(
        &self,
        chat_id: &str,
        section_id: Option<String>,
        after: Option<String>,
        before: Option<String>,
    ) -> Result<()> {
        self.section_change(SidebarSectionChange::Assign {
            session_id: chat_id.to_owned(),
            section_id,
            after,
            before,
        })
    }

    pub async fn create_project(
        &self,
        device_id: &str,
        path: &str,
        git_detected: bool,
    ) -> Result<String> {
        let (state, _) = self.inner.workspace.state();
        if let Some(existing) = state
            .spaces
            .iter()
            .find(|s| s.device_id == device_id && s.path == path)
        {
            return Ok(existing.id.clone());
        }
        let space = cielon_proto::Space {
            id: crate::new_id(),
            device_id: device_id.to_owned(),
            path: path.to_owned(),
            name: None,
            git_detected,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            icon: None,
            created_at: Utc::now(),
        };
        let id = space.id.clone();
        if let Some(live) = self.inner.live() {
            let asked = live
                .relay
                .call(
                    device_id,
                    cielon_rpc::methods::MUTATE,
                    serde_json::json!({
                        "op": "createSpace",
                        "spaceId": id,
                        "deviceId": device_id,
                        "path": path,
                        "gitDetected": git_detected,
                    }),
                )
                .await;
            match asked {
                Ok(_) => {
                    for _ in 0..50 {
                        if self
                            .inner
                            .workspace
                            .state()
                            .0
                            .spaces
                            .iter()
                            .any(|s| s.id == id)
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    return Ok(id);
                }
                Err(err) => {
                    tracing::info!(error = %err, "createSpace via host failed; writing locally")
                }
            }
        }
        self.inner.registry_write(|doc| doc.upsert_space(&space))?;
        Ok(id)
    }

    pub fn rename_project(&self, space_id: &str, name: Option<&str>) -> Result<()> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        if self
            .inner
            .registry_write(|doc| doc.rename_space(space_id, name))?
        {
            Ok(())
        } else {
            Err(ClientError::NotFound(space_id.to_owned()))
        }
    }

    pub fn delete_project(&self, space_id: &str) -> Result<()> {
        let (state, _) = self.inner.workspace.state();
        if !state.spaces.iter().any(|s| s.id == space_id) {
            let current_user = (!self.inner.credentials.user_id().trim().is_empty())
                .then_some(self.inner.credentials.user_id());
            let is_non_owner_shared_space = read(&self.inner.multiplayer).shares.values().any(|s| {
                s.space_id.as_deref() == Some(space_id)
                    && s.effective_role(current_user) != cielon_proto::ShareRole::Owner
            });
            if is_non_owner_shared_space {
                return Err(ClientError::PermissionDenied(
                    "only the owner can delete a shared project".into(),
                ));
            }
        }
        let root_chats: Vec<Chat> = state
            .chats
            .iter()
            .filter(|chat| chat.space_id.as_deref() == Some(space_id))
            .cloned()
            .collect();
        let mut cloud_chats: Vec<(String, cielon_proto::CloudScope)> = Vec::new();
        let mut seen_cloud: HashSet<String> = HashSet::new();
        let mut extra_descendants: Vec<String> = Vec::new();
        let mut seen_all: HashSet<String> = root_chats.iter().map(|c| c.id.clone()).collect();
        let mut owned_root_shares: Vec<String> = Vec::new();
        let mut deleted_child_ids: Vec<String> = Vec::new();

        for chat in &root_chats {
            if let Some(scope) = client_chat_cloud_scope(&chat.device_id)
                && seen_cloud.insert(chat.id.clone())
            {
                cloud_chats.push((chat.id.clone(), scope));
            }
            let desc = client_chat_descendants(&state.chats, &chat.id);
            let child_ids: Vec<String> = desc.iter().map(|(id, _)| id.clone()).collect();
            if self.is_owned_direct_share(&chat.id) {
                if !owned_root_shares.contains(&chat.id) {
                    owned_root_shares.push(chat.id.clone());
                }
            } else if self.has_owned_ancestor_share(&chat.id, &state.chats) {
                if !deleted_child_ids.contains(&chat.id) {
                    deleted_child_ids.push(chat.id.clone());
                }
                for cid in &child_ids {
                    if !deleted_child_ids.contains(cid) {
                        deleted_child_ids.push(cid.clone());
                    }
                }
            }
            for (desc_id, desc_scope) in desc {
                if let Some(scope) = desc_scope
                    && seen_cloud.insert(desc_id.clone())
                {
                    cloud_chats.push((desc_id.clone(), scope));
                }
                if self.is_owned_direct_share(&desc_id) && !owned_root_shares.contains(&desc_id) {
                    owned_root_shares.push(desc_id.clone());
                }
                if seen_all.insert(desc_id.clone()) {
                    extra_descendants.push(desc_id);
                }
            }
        }

        let deleted = self.inner.registry_write(|doc| {
            let res = doc.delete_space(space_id)?;
            for desc_id in &extra_descendants {
                let _ = doc.delete_chat(desc_id);
            }
            Ok(res)
        })?;
        self.delete_org_shares_on_chat_delete(owned_root_shares, deleted_child_ids);
        if !cloud_chats.is_empty() {
            self.delete_cloud_machines(cloud_chats);
        }
        let mut all_removed = deleted.chat_ids;
        for desc_id in extra_descendants {
            if !all_removed.contains(&desc_id) {
                all_removed.push(desc_id);
            }
        }
        for chat_id in all_removed {
            self.forget_local_session(&chat_id);
        }
        Ok(())
    }

    pub fn open_session(&self, chat_id: &str) -> Result<SessionHandle> {
        if let Some(core) = self.inner.session_core(chat_id) {
            return Ok(SessionHandle { core });
        }
        let meta = self
            .inner
            .resolve_chat_meta(chat_id)
            .ok_or_else(|| ClientError::NotFound(chat_id.to_owned()))?;
        self.inner.teardowns.wait_chat(chat_id);
        let mut journaled = 0;
        let (doc, cursor, hydrated) = match self.inner.backend() {
            Backend::Demo(demo) => (demo.session_doc(chat_id)?, 0, true),
            Backend::Live(live) => {
                let local = crate::live::room::load_local(&live.store, chat_id);
                journaled = local.journaled;
                (local.doc, local.cursor, local.had_content)
            }
        };
        let core = SessionCore::new(chat_id, &self.inner, doc, cursor);
        core.set_journaled(journaled);
        let core = {
            let mut sessions = lock(&self.inner.sessions);
            sessions
                .entry(chat_id.to_owned())
                .or_insert_with(|| core.clone())
                .clone()
        };
        if hydrated {
            core.set_hydrated();
        }
        core.ensure_room(&self.inner);
        core.touch();
        core.refresh();
        let on_cloud = cielon_proto::is_cloud_device(&meta.device_id, "");
        if on_cloud {
            self.inner.glance_cloud_sessions();
        }
        if let Some(live) = self.inner.live()
            && core.send_state().is_some()
            && live
                .store
                .sync_job_version(chat_id, crate::live::delivery::JOB)
                .ok()
                == Some(None)
        {
            self.inner.nudge_host(chat_id);
        }
        if let Some(demo) = self.inner.demo() {
            demo.session_opened(&core);
        }
        self.inner.evict_sessions();
        Ok(SessionHandle { core })
    }

    pub fn session(&self, chat_id: &str) -> Option<SessionHandle> {
        self.inner
            .session_core(chat_id)
            .map(|core| SessionHandle { core })
    }

    pub fn close_session(&self, chat_id: &str) {
        if let Some(handle) = self.session(chat_id) {
            handle.set_view_attached(false);
        }
        self.inner.evict_sessions();
    }

    pub async fn list_harnesses(&self, device_id: &str) -> Vec<HarnessInfo> {
        if let Some(list) = catalog::harnesses_without_asking(device_id) {
            return list;
        }
        let list = match self.inner.backend() {
            Backend::Demo(demo) => {
                crate::providers::with_demo_toggles(true, demo.list_harnesses(device_id).await)
            }
            Backend::Live(live) => {
                let cache = catalog::DiskCatalog::new(&self.inner.config.data_dir);
                let reply = live
                    .relay
                    .call(
                        device_id,
                        cielon_rpc::methods::LIST_HARNESSES,
                        serde_json::json!({}),
                    )
                    .await
                    .and_then(|v| {
                        serde_json::from_value::<Vec<HarnessInfo>>(v)
                            .map_err(|e| ClientError::HostError(e.to_string()))
                    });
                match reply {
                    Ok(list) => {
                        let list: Vec<HarnessInfo> =
                            list.into_iter().filter(|h| h.id != "mock").collect();
                        cache.put_harnesses(device_id, &list);
                        list
                    }
                    Err(err) => {
                        tracing::debug!(device = %device_id, error = %err, "ListHarnesses failed; using cache");
                        cache
                            .harnesses(device_id)
                            .unwrap_or_else(catalog::fallback_harnesses)
                    }
                }
            }
        };
        lock(&self.inner.harness_catalogs).insert(device_id.to_owned(), list.clone());
        self.inner.recompute_workspace();
        for core in self.inner.cores() {
            core.recompute_composer(&self.inner);
        }
        list
    }

    pub async fn list_models(&self, device_id: &str, harness: &str) -> Vec<ModelInfo> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.list_models(harness).await,
            Backend::Live(_) if cielon_proto::is_cloud_device(device_id, "") => {
                self.cloud_models(harness).await
            }
            Backend::Live(live) => {
                let cache = catalog::DiskCatalog::new(&self.inner.config.data_dir);
                let reply = live
                    .relay
                    .call(
                        device_id,
                        cielon_rpc::methods::LIST_MODELS,
                        serde_json::json!({ "harness": harness }),
                    )
                    .await
                    .and_then(|v| {
                        serde_json::from_value::<Vec<ModelInfo>>(v)
                            .map_err(|e| ClientError::HostError(e.to_string()))
                    });
                match reply {
                    Ok(list) if !list.is_empty() => {
                        let list = catalog::normalize_models(harness, list);
                        cache.put_models(device_id, harness, &list);
                        self.inner.recompute_workspace();
                        list
                    }
                    _ => match cache.models(device_id, harness) {
                        Some(list) => {
                            catalog::learn_labels(harness, &list);
                            list
                        }
                        None => catalog::fallback_models(harness),
                    },
                }
            }
        }
    }

    pub async fn register_push_target(
        &self,
        token: &str,
        environment: &str,
        prefs: PushPrefs,
    ) -> Result<()> {
        let Some(live) = self.inner.live() else {
            return Ok(());
        };
        let url = crate::live::urls::registry_push_target(
            &live.edge,
            self.inner.credentials.org_id(),
            &self.inner.config.device_id,
        );
        let token_value = self.inner.tokens.bearer().await?;
        let body = serde_json::json!({
            "token": token,
            "environment": environment,
            "prefs": { "done": prefs.done, "input": prefs.input, "failed": prefs.failed },
        });
        let response = crate::auth::http()
            .post(url)
            .bearer_auth(token_value)
            .json(&body)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(ClientError::HostError(format!(
                "push registration http {}",
                response.status()
            )));
        }
        Ok(())
    }

    pub async fn unregister_push_target(&self) -> Result<()> {
        let Some(live) = self.inner.live() else {
            return Ok(());
        };
        let url = crate::live::urls::registry_push_target(
            &live.edge,
            self.inner.credentials.org_id(),
            &self.inner.config.device_id,
        );
        let token_value = self.inner.tokens.bearer().await?;
        let response = crate::auth::http()
            .delete(url)
            .bearer_auth(token_value)
            .send()
            .await
            .map_err(|e| ClientError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(ClientError::HostError(format!(
                "push removal http {}",
                response.status()
            )));
        }
        Ok(())
    }

    pub async fn list_refs(&self, device_id: &str, repo_path: &str) -> Result<Vec<RepoRef>> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.list_refs(repo_path).await,
            Backend::Live(live) => {
                let value = live
                    .relay
                    .call(
                        device_id,
                        cielon_rpc::methods::LIST_REFS,
                        serde_json::json!({ "repoPath": repo_path }),
                    )
                    .await?;
                serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))
            }
        }
    }

    pub async fn search_files(
        &self,
        device_id: &str,
        chat_id: Option<String>,
        space_id: Option<String>,
        query: &str,
    ) -> Result<Vec<cielon_proto::FileSearchMatch>> {
        match self.inner.backend() {
            Backend::Demo(_) => {
                const FILES: &[&str] = &[
                    "crates/mobile/src/layout/mod.rs",
                    "crates/mobile/src/layout/markdown.rs",
                    "crates/mobile/src/layout/rows.rs",
                    "crates/text/src/layout.rs",
                    "crates/text/src/prepare.rs",
                    "crates/markdown/src/parser.rs",
                    "apps/ios/Zeron/Transcript/TranscriptListView.swift",
                    "apps/ios/Zeron/Composer/ComposerBar.swift",
                    "docs/mobile-rewrite.md",
                    "README.md",
                ];
                let q = query.to_lowercase();
                Ok(FILES
                    .iter()
                    .filter(|p| q.is_empty() || p.to_lowercase().contains(&q))
                    .map(|p| cielon_proto::FileSearchMatch {
                        path: (*p).to_owned(),
                        is_dir: false,
                    })
                    .collect())
            }
            Backend::Live(live) => {
                let value = live
                    .relay
                    .call(
                        device_id,
                        cielon_rpc::methods::SEARCH_FILES,
                        serde_json::json!({ "query": query, "chatId": chat_id, "spaceId": space_id }),
                    )
                    .await?;
                serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))
            }
        }
    }

    pub async fn list_folders(
        &self,
        device_id: &str,
        path: Option<String>,
    ) -> Result<FolderListing> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.list_folders(device_id, path).await,
            Backend::Live(live) => {
                let params = match path.filter(|p| !p.is_empty()) {
                    Some(path) => serde_json::json!({ "path": path }),
                    None => serde_json::json!({}),
                };
                let value = live
                    .relay
                    .call(device_id, cielon_rpc::methods::LIST_FOLDERS, params)
                    .await?;
                serde_json::from_value(value).map_err(|e| ClientError::HostError(e.to_string()))
            }
        }
    }

    pub async fn switch_ref(&self, device_id: &str, repo_path: &str, ref_name: &str) -> Result<()> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.switch_ref(repo_path, ref_name).await,
            Backend::Live(live) => live
                .relay
                .call(
                    device_id,
                    cielon_rpc::methods::SWITCH_REF,
                    serde_json::json!({ "repoPath": repo_path, "refName": ref_name }),
                )
                .await
                .map(|_| ()),
        }
    }

    pub async fn create_worktree(
        &self,
        device_id: &str,
        space_id: &str,
        repo_path: &str,
        branch: &str,
    ) -> Result<String> {
        match self.inner.backend() {
            Backend::Demo(demo) => demo.create_worktree(repo_path, branch).await,
            Backend::Live(live) => {
                let mut params = serde_json::json!({ "repoPath": repo_path, "branch": branch });
                if !space_id.is_empty() {
                    params["spaceId"] = serde_json::Value::String(space_id.to_owned());
                }
                let value = live
                    .relay
                    .call(device_id, cielon_rpc::methods::CREATE_WORKTREE, params)
                    .await?;
                value
                    .get("path")
                    .and_then(|p| p.as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| ClientError::HostError("CreateWorktree returned no path".into()))
            }
        }
    }

    pub async fn upload_attachment(
        &self,
        device_id: &str,
        name: &str,
        data: Vec<u8>,
        progress: Option<ProgressFn>,
    ) -> Result<String> {
        if data.len() > attachments::MAX_ATTACHMENT_BYTES {
            return Err(ClientError::InvalidArgument(format!(
                "{name} is larger than 24 MB"
            )));
        }
        match self.inner.backend() {
            Backend::Demo(demo) => {
                demo.upload(&self.inner, device_id, name, data, progress)
                    .await
            }
            Backend::Live(live) => {
                let upload_id = crate::new_id();
                let file_name = attachments::upload_file_name(name);
                let path = live
                    .relay
                    .upload(device_id, &upload_id, &file_name, &data, progress)
                    .await?;
                self.inner
                    .attachment_cache
                    .put(device_id, &path, Arc::new(data));
                Ok(path)
            }
        }
    }

    pub async fn read_attachment(&self, device_id: &str, path: &str) -> Result<Arc<Vec<u8>>> {
        if let Some(hit) = self.inner.attachment_cache.get(device_id, path) {
            return Ok(hit);
        }
        let bytes = match self.inner.backend() {
            Backend::Demo(demo) => demo.read_attachment(path)?,
            Backend::Live(live) => Arc::new(live.relay.read_attachment(device_id, path).await?),
        };
        self.inner
            .attachment_cache
            .put(device_id, path, bytes.clone());
        Ok(bytes)
    }

    pub fn set_network_online(&self, online: bool) {
        let was = self.inner.path_online.swap(online, Ordering::AcqRel);
        self.inner.path_report.send_if_modified(|path| {
            let changed = *path != Some(online);
            *path = Some(online);
            changed
        });
        if !self.inner.is_demo() {
            cielon_sync::wake::set_path_online(online);
        }
        if was != online {
            self.inner.recompute_connectivity();
            if online && let Some(live) = self.inner.live() {
                live.kick();
                self.kick_rooms();
            }
            if online {
                self.network_path_changed();
            }
        }
    }

    pub fn network_path_changed(&self) {
        if let Some(live) = self.inner.live() {
            if let Some(direct) = live.direct() {
                direct.network_changed();
            }
            live.kick();
            self.kick_rooms();
        }
        self.inner.terminals_wake.notify_waiters();
    }

    pub fn warm_direct(&self, chat_id: &str) {
        if let (Some(direct), Ok(device)) = (
            self.inner.live().and_then(|live| live.direct()),
            self.chat_host(chat_id),
        ) {
            direct.warm(&device);
        }
    }

    pub fn on_foreground(&self) {
        self.inner.foreground.store(true, Ordering::Release);
        if !self.inner.is_demo() {
            cielon_sync::wake::set_resting(false);
        }
        if let Some(direct) = self.inner.live().and_then(|live| live.direct()) {
            direct.rest(false);
        }
        let away = lock(&self.inner.backgrounded_at)
            .take()
            .map(|at| at.elapsed())
            .unwrap_or_default();
        if let Some(direct) = self.inner.live().and_then(|live| live.direct()) {
            direct.foreground(away);
        }
        self.inner.terminals_wake.notify_waiters();
        if let Some(live) = self.inner.live() {
            live.kick();
            live.probe_health();
            self.kick_rooms();
            if away >= SUSPENSION_CUTS_SOCKETS {
                for core in self.inner.cores() {
                    if core.view_attached()
                        && let Some(room) = core.room()
                    {
                        room.redial();
                    }
                }
            }
            live.relay.clear_unsupported();
            self.inner.reconcile_change_request_watches();
        }
        self.inner.tick();
    }

    pub fn on_background(&self) {
        self.inner.foreground.store(false, Ordering::Release);
        *lock(&self.inner.backgrounded_at) = Some(std::time::Instant::now());
        if let Some(live) = self.inner.live() {
            live.relay.stop_watches();
            live.flush_registry(&self.inner);
            for core in self.inner.cores() {
                core.flush();
                core.refresh_relay(&self.inner);
            }
        }
    }

    pub fn on_background_idle(&self) {
        if self.inner.is_demo() || self.inner.foreground.load(Ordering::Acquire) {
            return;
        }
        cielon_sync::wake::set_resting(true);
        if let Some(live) = self.inner.live() {
            live.relay.release();
            if let Some(direct) = live.direct() {
                direct.rest(true);
            }
        }
    }

    fn kick_rooms(&self) {
        for core in self.inner.cores() {
            if let Some(room) = core.room() {
                room.kick();
            }
        }
    }

    pub fn preload_sessions(&self) {
        let workspace = self.workspace();
        let front = &workspace.front;
        let candidates = front
            .pinned
            .iter()
            .chain(front.sections.iter().flat_map(|s| s.sessions.iter()))
            .chain(front.recent.iter())
            .filter(|row| row.room_gen >= 2);
        for row in candidates.take(PRELOAD_CAP) {
            if self.inner.session_core(&row.id).is_none() {
                let _ = self.open_session(&row.id);
            }
        }
    }

    pub fn open_session_ids(&self) -> Vec<String> {
        let mut cores = self.inner.cores();
        cores.sort_by_key(|c| std::cmp::Reverse(c.touched_ms()));
        cores.iter().map(|c| c.chat_id.clone()).collect()
    }
}

pub(crate) fn ms(at: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_millis_opt(at)
        .single()
        .unwrap_or_else(Utc::now)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushPrefs {
    pub done: bool,
    pub input: bool,
    pub failed: bool,
}

fn newly_fresh(before: &HashMap<String, i64>, after: &HashMap<String, i64>, now: i64) -> Vec<String> {
    let fresh = |at: i64| now - at < crate::connectivity::PRESENCE_FRESH_MS;
    after
        .iter()
        .filter(|(device, at)| fresh(**at) && !before.get(*device).is_some_and(|b| fresh(*b)))
        .map(|(device, _)| device.clone())
        .collect()
}

fn client_chat_cloud_scope(device_id: &str) -> Option<cielon_proto::CloudScope> {
    cielon_proto::is_cloud_device(device_id, "").then(|| {
        if cielon_proto::is_org_cloud_device(device_id) {
            cielon_proto::CloudScope::Org
        } else {
            cielon_proto::CloudScope::Personal
        }
    })
}

fn client_chat_descendants(
    chats: &[Chat],
    root: &str,
) -> Vec<(String, Option<cielon_proto::CloudScope>)> {
    let mut out = Vec::new();
    let mut seen: HashSet<&str> = HashSet::from([root]);
    let mut frontier: Vec<&str> = vec![root];
    while let Some(parent) = frontier.pop() {
        for chat in chats {
            if chat.parent_chat_id.as_deref() != Some(parent) {
                continue;
            }
            if !seen.insert(chat.id.as_str()) {
                continue;
            }
            out.push((chat.id.clone(), client_chat_cloud_scope(&chat.device_id)));
            frontier.push(chat.id.as_str());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_counts_as_back_only_when_it_turns_fresh() {
        let fresh = crate::connectivity::PRESENCE_FRESH_MS;
        let now = 10 * fresh;
        let before = HashMap::from([("stale".to_string(), now - 2 * fresh), ("up".to_string(), now - 1)]);
        let after = HashMap::from([
            ("stale".to_string(), now),
            ("up".to_string(), now),
            ("new".to_string(), now),
            ("old".to_string(), now - 2 * fresh),
        ]);
        let mut back = newly_fresh(&before, &after, now);
        back.sort();
        assert_eq!(back, vec!["new".to_string(), "stale".to_string()]);
    }

    #[test]
    fn demo_replica_is_local_only_and_never_queues() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ClientConfig::new("https://edge.invalid", dir.path());
        config.device_id = "ios-test".into();
        let client = Client::new(
            config,
            Credentials::Demo(Default::default()),
            Arc::new(crate::events::NullListener),
        )
        .unwrap();
        let chat_id = client
            .inner
            .workspace
            .mutate(|doc| doc.read_chats())
            .unwrap()
            .into_iter()
            .find(|c| c.parent_chat_id.is_none())
            .expect("seeded chat")
            .id;
        for i in 0..20 {
            client
                .rename_session(&chat_id, &format!("title {i}"))
                .unwrap();
        }
        let (pending, title) = client.inner.workspace.mutate(|doc| {
            (
                doc.pending_len(),
                doc.chat(&chat_id).unwrap().unwrap().title,
            )
        });
        assert_eq!(pending, 0);
        assert_eq!(title.as_deref(), Some("title 19"));
    }

    #[test]
    fn legacy_docs_and_entities_load_without_multiplayer_fields() {
        use cielon_doc::{SessionCommandEntry, SessionDoc, SessionMessageEntry};

        let legacy_chat: Chat = serde_json::from_value(serde_json::json!({
            "id": "chat-legacy-1",
            "deviceId": "dev-mac",
            "title": "Legacy chat",
            "archived": false,
            "createdAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(legacy_chat.room_gen, None);
        assert_eq!(legacy_chat.sleep, None);

        let mut registry = RegistryDoc::new("dev-mac");
        registry.upsert_chat(&legacy_chat).unwrap();
        assert_eq!(
            registry.chat("chat-legacy-1").unwrap().unwrap().title.as_deref(),
            Some("Legacy chat")
        );

        let legacy_msg: SessionMessageEntry = serde_json::from_value(serde_json::json!({
            "id": "m1",
            "role": "user",
            "parts": [{ "kind": "text", "id": "t1", "text": "hello" }],
            "createdAt": 1000,
            "deviceId": "dev-mac"
        }))
        .unwrap();
        assert_eq!(legacy_msg.author_user_id, None);
        assert_eq!(legacy_msg.author_name, None);

        let legacy_cmd: SessionCommandEntry = serde_json::from_value(serde_json::json!({
            "id": "cmd1",
            "payload": { "kind": "interrupt" },
            "issuedBy": "ios-1",
            "issuedAt": 1000,
            "status": "pending"
        }))
        .unwrap();
        assert_eq!(legacy_cmd.author_user_id, None);
        assert_eq!(legacy_cmd.verified_by_edge, None);

        let doc = SessionDoc::init("chat-legacy-1").unwrap();
        doc.push_message(&legacy_msg).unwrap();
        doc.queue_command(&legacy_cmd).unwrap();
        assert_eq!(doc.read_entries().unwrap().len(), 1);
        assert_eq!(doc.read_commands().unwrap().len(), 1);
    }

    #[test]
    fn current_multiplayer_payloads_deserialize_into_simulated_older_clients() {
        #[derive(Debug, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct OldClientChat {
            id: String,
            device_id: String,
            title: Option<String>,
            archived: bool,
        }

        #[derive(Debug, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct OldClientMessage {
            id: String,
            role: String,
            created_at: i64,
        }

        #[derive(Debug, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct OldClientShare {
            chat_id: String,
            org_id: String,
            owner_user_id: String,
            title: String,
        }

        let current_chat = serde_json::json!({
            "id": "c-new",
            "deviceId": "org-cloud-1",
            "title": "Shared rollout",
            "archived": false,
            "createdAt": "2026-12-10T00:00:00Z",
            "roomGen": 2,
            "sleep": null,
            "sourceContext": {
                "checkoutId": "co-1",
                "repoRoot": "/repo",
                "cwd": "/repo",
                "branch": "main",
                "observedAt": "2026-12-10T00:00:00Z"
            }
        });
        let old_chat: OldClientChat = serde_json::from_value(current_chat).unwrap();
        assert_eq!(old_chat.id, "c-new");
        assert_eq!(old_chat.device_id, "org-cloud-1");
        assert_eq!(old_chat.title.as_deref(), Some("Shared rollout"));
        assert!(!old_chat.archived);

        let current_msg = serde_json::json!({
            "id": "m-new",
            "role": "user",
            "parts": [{ "kind": "text", "id": "t1", "text": "ship it" }],
            "createdAt": 2000,
            "deviceId": "ios-2",
            "authorUserId": "user-maya",
            "authorName": "Maya Lin"
        });
        let old_msg: OldClientMessage = serde_json::from_value(current_msg).unwrap();
        assert_eq!(old_msg.id, "m-new");
        assert_eq!(old_msg.role, "user");
        assert_eq!(old_msg.created_at, 2000);

        let current_share = cielon_proto::ShareSummary {
            chat_id: "s1".into(),
            root_chat_id: "s1".into(),
            org_id: "org-1".into(),
            owner_user_id: "user-1".into(),
            host_device_id: "org-cloud-1".into(),
            host_kind: cielon_proto::SessionHostKind::OrgCloud,
            space_id: None,
            repo_id: None,
            github_repo: Some("acme/repo".into()),
            branch: Some("main".into()),
            title: "Team rollout".into(),
            org_role: cielon_proto::OrgShareRole::Driver,
            local_terminal_opt_in: false,
            local_write_opt_in: true,
            owner_only_approvals: false,
            frozen: false,
            archived: false,
            acl_version: 3,
            updated_at: 99,
            role: cielon_proto::ShareRole::Driver,
            members: Vec::new(),
            supports_control_grants: true,
            owner_driven_reason: None,
        };
        let encoded = serde_json::to_value(&current_share).unwrap();
        let old_share: OldClientShare = serde_json::from_value(encoded).unwrap();
        assert_eq!(old_share.chat_id, "s1");
        assert_eq!(old_share.org_id, "org-1");
        assert_eq!(old_share.owner_user_id, "user-1");
        assert_eq!(old_share.title, "Team rollout");
    }

    #[tokio::test]
    async fn demo_multiplayer_shared_sessions_viewer_guard_comments_presence_and_fork() {
        use crate::session::{BusyPolicy, SendOutcome, SendRequest};
        use cielon_proto::{
            CloudScope, ForkTarget, PresenceState, SessionHostKind, ShareRole, SubscriptionState,
        };

        let dir = tempfile::tempdir().unwrap();
        let mut config = ClientConfig::new("https://edge.invalid", dir.path());
        config.device_id = "ios-demo-test".into();
        let client = Client::new(
            config,
            Credentials::Demo(Default::default()),
            Arc::new(crate::events::NullListener),
        )
        .unwrap();

        assert_eq!(client.shared_feed_state(), SubscriptionState::Ready);
        let policies = client.org_policies();
        assert!(policies.org_cloud_enabled);
        assert!(policies.allow_whole_org_share);
        assert_eq!(client.org_features(), cielon_proto::OrgFeatures::default());

        let shared = client.shared_chats();
        assert_eq!(shared.len(), 2);
        let cloud_driver = shared
            .iter()
            .find(|c| c.chat_id == "demo-shared-cloud-driver")
            .expect("demo cloud driver shared chat");
        assert_eq!(cloud_driver.role, ShareRole::Driver);
        assert_eq!(cloud_driver.host_kind, SessionHostKind::OrgCloud);
        assert!(!cloud_driver.is_read_only());

        let local_viewer = shared
            .iter()
            .find(|c| c.chat_id == "demo-shared-local-viewer")
            .expect("demo local viewer shared chat");
        assert_eq!(local_viewer.role, ShareRole::Viewer);
        assert_eq!(local_viewer.host_kind, SessionHostKind::Local);
        assert!(local_viewer.is_read_only());

        let viewer_session = client.open_session("demo-shared-local-viewer").unwrap();
        assert_eq!(viewer_session.share_role(), ShareRole::Viewer);
        assert!(viewer_session.is_read_only());
        assert!(!viewer_session.is_frozen());
        let snap = viewer_session.snapshot();
        assert!(snap.read_only);
        assert_eq!(snap.share_role, ShareRole::Viewer);
        assert_eq!(snap.host_kind, SessionHostKind::Local);
        assert_eq!(snap.presence.len(), 3);
        assert_eq!(snap.comments.len(), 2);
        assert_eq!(snap.comments_state, SubscriptionState::Ready);

        // Read-only enforcement on Viewer session.
        for busy in [BusyPolicy::Queue, BusyPolicy::Steer] {
            let err = viewer_session
                .send(SendRequest {
                    text: "try write".into(),
                    busy,
                    attachments: Vec::new(),
                    worktree: None,
                })
                .unwrap_err();
            assert!(
                matches!(err, ClientError::HostError(ref msg) if msg.starts_with("read_only")),
                "expected read_only error, got {err:?}"
            );
        }
        assert!(matches!(
            viewer_session.interrupt().unwrap_err(),
            ClientError::HostError(ref msg) if msg.starts_with("read_only")
        ));
        assert!(matches!(
            viewer_session.respond_input("req-1", Vec::new()).unwrap_err(),
            ClientError::HostError(ref msg) if msg.starts_with("read_only")
        ));
        assert!(matches!(
            viewer_session.enqueue("q1", Vec::new(), false).unwrap_err(),
            ClientError::HostError(ref msg) if msg.starts_with("read_only")
        ));

        // Viewer CAN update presence, post/edit/delete comments, and fork.
        viewer_session
            .set_presence(PresenceState::Commenting)
            .await
            .unwrap();
        assert!(
            viewer_session
                .presence()
                .iter()
                .any(|m| m.device_id == "ios-demo-test" && m.state == PresenceState::Commenting)
        );

        let created = viewer_session
            .post_comment(
                "Viewer team note".into(),
                Some("dslv-m2".into()),
            )
            .await
            .unwrap();
        assert_eq!(created.body, "Viewer team note");
        assert_eq!(created.reply_to_message_id.as_deref(), Some("dslv-m2"));
        assert_eq!(viewer_session.comments().len(), 3);

        let edited = viewer_session
            .edit_comment(created.id.clone(), "Edited team note".into())
            .await
            .unwrap();
        assert_eq!(edited.body, "Edited team note");
        assert!(edited.edited_at.is_some());

        viewer_session
            .delete_comment(created.id.clone())
            .await
            .unwrap();
        assert!(
            viewer_session
                .comments()
                .into_iter()
                .find(|c| c.id == created.id)
                .is_some_and(|c| c.deleted_at.is_some())
        );

        let space_id = client.workspace().projects[0].id.clone();
        let forked_local = client
            .fork_chat(
                "demo-shared-local-viewer",
                ForkTarget::LocalSpace {
                    space_id,
                    branch: Some("fix/race-detector-fork".into()),
                    create_worktree: true,
                },
                Some("dslv-m1".into()),
            )
            .await
            .unwrap();
        assert_eq!(forked_local.copied_messages, 1);
        assert_eq!(forked_local.forked_from.source_chat_id, "demo-shared-local-viewer");
        assert_eq!(forked_local.forked_from.at_message_id.as_deref(), Some("dslv-m1"));
        let forked_session = client.open_session(&forked_local.chat_id).unwrap();
        assert!(!forked_session.is_read_only());
        assert_eq!(forked_session.snapshot().transcript_len, 1);

        let forked_cloud = client
            .fork_chat(
                "demo-shared-cloud-driver",
                ForkTarget::Cloud {
                    repo_url: Some("https://github.com/acme/zeron-api".into()),
                    branch: None,
                    scope: CloudScope::Personal,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(forked_cloud.copied_messages, 2);
        assert!(cielon_proto::is_cloud_device(&forked_cloud.chat.device_id, ""));

        // Driver CAN drive Cloud shared chat.
        let driver_session = client.open_session("demo-shared-cloud-driver").unwrap();
        assert!(!driver_session.is_read_only());
        assert_eq!(driver_session.share_role(), ShareRole::Driver);
        let send_outcome = driver_session
            .send(SendRequest::text("Also check token leeway."))
            .unwrap();
        assert!(matches!(send_outcome, SendOutcome::Started { .. }));
    }

    fn make_test_share(chat_id: &str, acl_version: u64, frozen: bool) -> cielon_proto::ShareSummary {
        cielon_proto::ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "owner-1".into(),
            host_device_id: "dev-1".into(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: format!("Share {chat_id} v{acl_version}"),
            org_role: cielon_proto::OrgShareRole::Viewer,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: false,
            frozen,
            archived: false,
            acl_version,
            updated_at: 200,
            role: cielon_proto::ShareRole::Viewer,
            members: Vec::new(),
            supports_control_grants: false,
            owner_driven_reason: None,
        }
    }

    #[test]
    fn multiplayer_state_blocks_stale_share_rollback_and_resurrection_until_org_or_epoch_reset() {
        let creds = Credentials::Dev {
            user_id: "user-1".into(),
            org_id: "org-1".into(),
        };
        let mut mp = MultiplayerState::new(&creds);

        // Frozen share at acl_version = 4 must not roll back to v3 unfrozen.
        assert!(mp.upsert_share(make_test_share("c1", 4, true)));
        assert!(!mp.upsert_share(make_test_share("c1", 3, false)));
        assert!(mp.shares["c1"].frozen);
        assert_eq!(mp.shares["c1"].acl_version, 4);

        // Snapshot replacement at lower acl_version keeps newer cached share.
        assert!(!mp.replace_shares(vec![make_test_share("c1", 2, false)]));
        assert!(mp.shares["c1"].frozen);
        assert_eq!(mp.shares["c1"].acl_version, 4);

        // Versioned removal tombstones c1 at v5 so delayed v4/v5 shares cannot resurrect it.
        assert!(mp.remove_share("c1", Some(5)));
        assert!(!mp.shares.contains_key("c1"));
        assert!(!mp.upsert_share(make_test_share("c1", 5, false)));
        assert!(!mp.replace_shares(vec![make_test_share("c1", 4, false)]));
        assert!(!mp.shares.contains_key("c1"));

        // Strictly newer version (v6) restores the share; stale v5 removal is ignored.
        assert!(mp.upsert_share(make_test_share("c1", 6, false)));
        assert_eq!(mp.shares["c1"].acl_version, 6);
        assert!(!mp.remove_share("c1", Some(5)));
        assert!(mp.shares.contains_key("c1"));

        // Epoch reset clears tombstones so v1 in the new epoch is accepted.
        assert!(mp.remove_share("c1", Some(7)));
        assert!(!mp.reset_for_org_or_epoch("org-1", 0));
        assert!(!mp.upsert_share(make_test_share("c1", 7, false)));
        assert!(mp.reset_for_org_or_epoch("org-1", 1));
        assert!(mp.upsert_share(make_test_share("c1", 1, false)));

        // Org switch also clears tombstones.
        assert!(mp.remove_share("c1", Some(9)));
        assert!(mp.reset_for_org_or_epoch("org-2", 1));
        assert!(mp.upsert_share(make_test_share("c1", 1, false)));
    }

    #[tokio::test]
    async fn viewer_control_grant_unlocks_write_and_presence_preserves_open_door_and_draft() {
        use crate::session::{SendOutcome, SendRequest};
        use cielon_proto::{ControlGrant, ControlGrantScope, ControlGrantStatus, PresenceState};

        let dir = tempfile::tempdir().unwrap();
        let mut config = ClientConfig::new("https://edge.invalid", dir.path());
        config.device_id = "ios-grant-test".into();
        let client = Client::new(
            config,
            Credentials::Demo(Default::default()),
            Arc::new(crate::events::NullListener),
        )
        .unwrap();

        let chat_id = "demo-shared-local-viewer";
        assert!(client.share_supports_control_grants(chat_id));
        let viewer = client.open_session(chat_id).unwrap();
        assert!(viewer.supports_control_grants());
        assert!(!viewer.has_active_control_grant());
        assert!(viewer.is_read_only());

        // Approved grant for the current demo user unlocks writes on the Viewer session.
        let now = now_ms();
        let approved = ControlGrant {
            seq: 1,
            rev_seq: None,
            id: "grant-1".into(),
            chat_id: chat_id.into(),
            requester_user_id: client.user_id().to_owned(),
            scope: ControlGrantScope::FifteenMinutes,
            status: ControlGrantStatus::Approved,
            created_at: now - 1_000,
            updated_at: now,
            expires_at: Some(now + 60_000),
            ..Default::default()
        };
        assert!(viewer.merge_control_grants(vec![approved.clone()]));
        assert!(viewer.has_active_control_grant());
        assert!(!viewer.is_read_only());
        assert!(!viewer.snapshot().read_only);
        assert!(matches!(
            viewer.send(SendRequest::text("Viewer with control grant")).unwrap(),
            SendOutcome::Started { .. } | SendOutcome::Queued { .. } | SendOutcome::Steered { .. }
        ));

        // Revoking the grant reverts the Viewer session back to read-only.
        let revoked = ControlGrant {
            rev_seq: Some(2),
            status: ControlGrantStatus::Revoked,
            revoked_at: Some(now + 100),
            ..approved
        };
        assert!(viewer.merge_control_grants(vec![revoked]));
        assert!(!viewer.has_active_control_grant());
        assert!(viewer.is_read_only());
        assert!(viewer.snapshot().read_only);
        assert!(matches!(
            viewer.send(SendRequest::text("Blocked after revoke")).unwrap_err(),
            ClientError::HostError(ref msg) if msg.starts_with("read_only")
        ));

        // Expired grant does not unlock writes.
        let expired = ControlGrant {
            seq: 3,
            rev_seq: None,
            id: "grant-expired".into(),
            chat_id: chat_id.into(),
            requester_user_id: client.user_id().to_owned(),
            scope: ControlGrantScope::FifteenMinutes,
            status: ControlGrantStatus::Approved,
            created_at: now - 120_000,
            updated_at: now - 60_000,
            expires_at: Some(now - 1),
            ..Default::default()
        };
        viewer.merge_control_grants(vec![expired]);
        assert!(!viewer.has_active_control_grant());
        assert!(viewer.is_read_only());

        // Frozen share stays strictly read-only even with an active Approved grant.
        let active_again = ControlGrant {
            seq: 4,
            rev_seq: None,
            id: "grant-frozen".into(),
            chat_id: chat_id.into(),
            requester_user_id: client.user_id().to_owned(),
            scope: ControlGrantScope::Session,
            status: ControlGrantStatus::Approved,
            created_at: now,
            updated_at: now,
            ..Default::default()
        };
        viewer.merge_control_grants(vec![active_again]);
        assert!(!viewer.is_read_only());
        {
            let mut mp = write(&client.inner.multiplayer);
            mp.shares.get_mut(chat_id).unwrap().frozen = true;
        }
        assert!(viewer.is_read_only());
        assert!(!viewer.has_active_control_grant());

        // Presence tracks open_door and typing_draft transitions cleanly.
        viewer
            .set_presence_update(
                PresenceState::Typing,
                Some(true),
                Some(Some("  checking\tthe   race  ".into())),
            )
            .await
            .unwrap();
        let me = viewer
            .presence()
            .into_iter()
            .find(|m| m.device_id == "ios-grant-test")
            .expect("local presence member");
        assert_eq!(me.state, PresenceState::Typing);
        assert_eq!(me.open_door, Some(true));
        assert_eq!(me.typing_draft.as_deref(), Some("checking the race"));

        // Moving to Viewing preserves open_door when None, and clears typing_draft.
        viewer
            .set_presence_update(PresenceState::Viewing, None, None)
            .await
            .unwrap();
        let me = viewer
            .presence()
            .into_iter()
            .find(|m| m.device_id == "ios-grant-test")
            .expect("local presence member");
        assert_eq!(me.open_door, Some(true));
        assert_eq!(me.typing_draft, None);

        // Explicit open_door = Some(false) closes the door.
        viewer
            .set_presence_update(PresenceState::Viewing, Some(false), None)
            .await
            .unwrap();
        let me = viewer
            .presence()
            .into_iter()
            .find(|m| m.device_id == "ios-grant-test")
            .expect("local presence member");
        assert_eq!(me.open_door, None);

        // Leaving clears both open_door and typing_draft.
        viewer
            .set_presence_update(
                PresenceState::Typing,
                Some(true),
                Some(Some("still typing".into())),
            )
            .await
            .unwrap();
        viewer.set_presence(PresenceState::Left).await.unwrap();
        let me = viewer
            .presence()
            .into_iter()
            .find(|m| m.device_id == "ios-grant-test")
            .expect("local presence member");
        assert_eq!(me.state, PresenceState::Left);
        assert_eq!(me.open_door, None);
        assert_eq!(me.typing_draft, None);
    }

    #[test]
    fn close_session_eviction_releases_sessions_lock_and_serializes_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ClientConfig::new("https://edge.invalid", dir.path());
        config.device_id = "ios-evict-test".into();
        let client = Client::new(
            config,
            Credentials::Demo(Default::default()),
            Arc::new(crate::events::NullListener),
        )
        .unwrap();

        // Open more than WARM_SESSION_CAP sessions so closing/opening triggers eviction.
        let ids = [
            "chat-home",
            "chat-cjk",
            "chat-deploy",
            "chat-blog",
            "chat-ios-scroll",
            "chat-ios-keyboard",
            "chat-tabs",
            "chat-picker",
        ];
        let mut weaks = Vec::new();
        for id in ids {
            let handle = client.open_session(id).unwrap();
            let weak = Arc::downgrade(&client.inner.session_core(id).unwrap());
            weaks.push((id, weak));
            drop(handle);
            client.close_session(id);
        }

        // Wait for background eviction teardown to finish and verify evicted SessionCores dropped.
        client.inner.teardowns.wait_all();
        let open_now = client.open_session_ids();
        assert!(
            open_now.len() <= WARM_SESSION_CAP,
            "idle sessions should be capped at WARM_SESSION_CAP, got {open_now:?}"
        );
        let evicted_id = weaks
            .iter()
            .find(|(id, weak)| !open_now.iter().any(|o| o == id) && weak.upgrade().is_none())
            .map(|(id, _)| *id)
            .expect("at least one evicted SessionCore should have been dropped off-thread");

        // Verify per-chat TeardownTracker: an in-flight teardown for `evicted_id` must NOT
        // block opening/closing unrelated chats, while reopening `evicted_id` waits cleanly
        // until its teardown completes.
        let blocker = client.inner.teardowns.begin(evicted_id);
        let unrelated = client.open_session("chat-picker").unwrap();
        drop(unrelated);

        let client_for_reopen = client.clone();
        let reopen_id = evicted_id.to_owned();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let join = std::thread::spawn(move || {
            let reopened = client_for_reopen.open_session(&reopen_id).unwrap();
            let _ = done_tx.send(reopened.chat_id().to_owned());
        });

        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_millis(60))
                .is_err(),
            "reopen of chat with active teardown must wait for teardown completion"
        );
        drop(blocker);
        let reopened_id = done_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("reopen should proceed once teardown completes");
        assert_eq!(reopened_id, evicted_id);
        join.join().unwrap();

        // Verify forget_local_session removes from `sessions` synchronously without holding
        // the lock across background cleanup.
        let target_weak = Arc::downgrade(&client.inner.session_core(evicted_id).unwrap());
        client.forget_local_session(evicted_id);
        assert!(
            client.inner.session_core(evicted_id).is_none(),
            "forget_local_session must remove session from map before returning"
        );
        client.inner.teardowns.wait_chat(evicted_id);
        assert!(
            target_weak.upgrade().is_none(),
            "forgotten SessionCore should be dropped by background teardown"
        );

        client.shutdown();
    }

    #[test]
    fn archived_non_owner_shares_are_filtered_and_guest_mutations_rejected_without_tombstone() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ClientConfig::new("https://edge.invalid", dir.path());
        config.device_id = "ios-mp-guard".into();
        let client = Client::new(
            config,
            Credentials::Demo(Default::default()),
            Arc::new(crate::events::NullListener),
        )
        .unwrap();

        let mut guest_archived = make_test_share("guest-arch", 1, false);
        guest_archived.archived = true;
        guest_archived.role = cielon_proto::ShareRole::Driver;
        guest_archived.supports_control_grants = true;
        guest_archived.space_id = Some("foreign-space".into());

        let mut owned_archived = make_test_share("owned-arch", 1, false);
        owned_archived.owner_user_id = client.user_id().to_owned();
        owned_archived.role = cielon_proto::ShareRole::Owner;
        owned_archived.archived = true;

        {
            let mut mp = write(&client.inner.multiplayer);
            mp.upsert_share(guest_archived.clone());
            mp.upsert_share(owned_archived.clone());
            mp.merge_control_grants(
                "guest-arch",
                vec![cielon_proto::ControlGrant {
                    seq: 1,
                    id: "g1".into(),
                    chat_id: "guest-arch".into(),
                    requester_user_id: client.user_id().to_owned(),
                    scope: cielon_proto::ControlGrantScope::Session,
                    status: cielon_proto::ControlGrantStatus::Approved,
                    created_at: 1,
                    updated_at: 1,
                    ..Default::default()
                }],
            );
        }
        client.inner.notify_multiplayer_changed();

        let shared = client.shared_chats();
        assert!(
            shared.iter().all(|s| s.chat_id != "guest-arch"),
            "archived non-owner share must be filtered out of active shared_chats"
        );
        let owned_item = shared
            .iter()
            .find(|s| s.chat_id == "owned-arch")
            .expect("owned archived share remains visible with archived=true");
        assert!(owned_item.archived);

        // Archived guest share is read-only and has no active control grant.
        let meta = client.inner.resolve_chat_meta("guest-arch").unwrap();
        assert!(meta.archived);
        assert!(meta.is_read_only());
        assert!(client.active_control_grant("guest-arch").is_none());

        // Guest cannot delete or archive/unarchive a shared chat or foreign shared project,
        // and no tombstone is written into guest's RegistryDoc.
        assert!(matches!(
            client.delete_session("guest-arch"),
            Err(ClientError::PermissionDenied(_))
        ));
        assert!(matches!(
            client.archive_session("guest-arch"),
            Err(ClientError::PermissionDenied(_))
        ));
        assert!(matches!(
            client.unarchive_session("guest-arch"),
            Err(ClientError::PermissionDenied(_))
        ));
        assert!(matches!(
            client.delete_project("foreign-space"),
            Err(ClientError::PermissionDenied(_))
        ));
        let tombstoned = client
            .inner
            .workspace
            .mutate(|doc| doc.chat_deleted("guest-arch"));
        assert!(
            !tombstoned,
            "guest delete rejection must NEVER pollute RegistryDoc with a tombstone"
        );

        // ShareRemove with reason=chat_deleted and child_chat_ids records removal reason on root & child.
        client.inner.handle_org_event(cielon_sync::OrgRoomEvent::ShareRemove {
            chat_id: "guest-arch".into(),
            reason: Some("chat_deleted".into()),
            child_chat_ids: vec!["guest-child-1".into()],
        });
        assert_eq!(
            client.inner.share_removal_reason("guest-arch").as_deref(),
            Some("chat_deleted")
        );
        assert_eq!(
            client.inner.share_removal_reason("guest-child-1").as_deref(),
            Some("chat_deleted")
        );

        client.shutdown();
    }

    #[test]
    fn client_chat_descendants_cascades_local_and_cloud_and_grandchildren() {
        let now = Utc::now();
        let make = |id: &str, device_id: &str, parent: Option<&str>| Chat {
            id: id.into(),
            device_id: device_id.into(),
            title: None,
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
        let chats = vec![
            make("root", "dev-mac", None),
            make("child-personal", "cloud-1", Some("root")),
            make("grandchild-local", "dev-mac", Some("child-personal")),
            make("great-org", "org-cloud-2", Some("grandchild-local")),
        ];
        let mut desc = client_chat_descendants(&chats, "root");
        desc.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            desc,
            vec![
                ("child-personal".into(), Some(cielon_proto::CloudScope::Personal)),
                ("grandchild-local".into(), None),
                ("great-org".into(), Some(cielon_proto::CloudScope::Org)),
            ]
        );
    }

    #[test]
    fn owner_driven_reason_exposed_and_blocks_viewer_active_control_grant() {
        let creds = Credentials::Dev {
            user_id: "user-viewer".into(),
            org_id: "org-1".into(),
        };
        let mut mp = MultiplayerState::new(&creds);
        let mut share = make_test_share("chat-agy", 1, false);
        share.supports_control_grants = true;
        share.owner_driven_reason = Some("antigravity_consumer_oauth".into());
        assert!(mp.upsert_share(share));

        mp.merge_control_grants(
            "chat-agy",
            vec![cielon_proto::ControlGrant {
                seq: 1,
                rev_seq: Some(1),
                id: "cg-1".into(),
                chat_id: "chat-agy".into(),
                requester_user_id: "user-viewer".into(),
                scope: cielon_proto::ControlGrantScope::FifteenMinutes,
                status: cielon_proto::ControlGrantStatus::Approved,
                created_at: 100,
                updated_at: 100,
                decided_at: Some(100),
                decided_by_user_id: Some("user-owner".into()),
                expires_at: Some(9_999_999_999_999),
                ..Default::default()
            }],
        );

        assert_eq!(
            mp.owner_driven_reason("chat-agy").as_deref(),
            Some("antigravity_consumer_oauth")
        );
        assert!(
            mp.active_control_grant_for("chat-agy", "user-viewer", 200)
                .is_none(),
            "owner_driven_reason must disable viewer temporary control grants"
        );

        let meta = ResolvedChatMeta {
            device_id: "host-1".into(),
            cwd: None,
            config: None,
            room_gen: 2,
            has_messages: true,
            title: Some("Agy".into()),
            share_role: cielon_proto::ShareRole::Viewer,
            host_kind: cielon_proto::SessionHostKind::Local,
            frozen: false,
            archived: false,
            supports_control_grants: true,
            owner_driven_reason: Some("antigravity_consumer_oauth".into()),
            has_active_control_grant: true,
            teammate_share: true,
        };
        assert!(meta.is_read_only());
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn client_new_with_runtime_runs_on_single_thread_paused_runtime_with_isolated_env() {
        use std::sync::atomic::{AtomicI64, Ordering};

        struct FixedClock(AtomicI64);
        impl cielon_sync::Clock for FixedClock {
            fn wall_ms(&self) -> i64 {
                self.0.load(Ordering::SeqCst)
            }
            fn now(&self) -> tokio::time::Instant {
                tokio::time::Instant::now()
            }
        }

        struct NoopListener;
        impl ClientListener for NoopListener {
            fn on_event(&self, _event: ClientEvent) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FixedClock(AtomicI64::new(1_700_000_123_456)));
        let signals = cielon_sync::NodeSignals::isolated();
        let env = cielon_sync::SyncEnv::new(
            clock.clone(),
            Arc::new(cielon_sync::OsEntropy),
            signals.clone(),
        );
        let config = ClientConfig {
            device_id: "sim-device-1".into(),
            device_name: "Sim Phone".into(),
            platform: "test".into(),
            app_version: "0.0.0-test".into(),
            data_dir: dir.path().to_path_buf(),
            edge_url: "http://127.0.0.1:1".into(),
            relay_layer: true,
        };
        let handle = tokio::runtime::Handle::current();
        let client = Client::new_with_runtime(
            config,
            Credentials::Dev {
                user_id: "user-sim".into(),
                org_id: "org-sim".into(),
            },
            Arc::new(NoopListener),
            handle.clone(),
            env,
        )
        .unwrap();

        assert_eq!(client.runtime().id(), handle.id());
        assert_eq!(client.sync_env().wall_ms(), 1_700_000_123_456);
        assert!(!signals.is_resting());

        // RegistryDoc inside Client::new_with_runtime uses the injected SyncEnv clock.
        let hlc = client.inner.workspace.mutate(|doc| {
            doc.upsert_chat(&cielon_proto::Chat {
                id: "sim-chat".into(),
                device_id: "sim-device-1".into(),
                title: Some("Simulated".into()),
                archived: false,
                cwd: None,
                branch: None,
                checkout_id: None,
                source_context: None,
                config: None,
                last_message_preview: None,
                last_message_at: None,
                created_at: Utc::now(),
                harness_session_id: None,
                harness_session_cwd: None,
                harness_session_harness: None,
                space_id: None,
                last_seen_at: None,
                room_gen: Some(2),
                parent_chat_id: None,
                child_kind: None,
                sleep: None,
                api_usage: None,
                kind: Default::default(),
                navigator: None,
            })
            .unwrap();
            let hlc = doc
                .take_pushable()
                .first()
                .and_then(|b| b.ops.first())
                .map(|o| o.hlc.clone())
                .unwrap();
            doc.mark_disconnected();
            hlc
        });
        assert!(
            hlc.starts_with("1700000123456-"),
            "expected HLC rooted at injected clock wall_ms, got {hlc}"
        );

        // Advance virtual time on the single-thread paused runtime without hanging or blocking.
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        client.shutdown();
    }
}
