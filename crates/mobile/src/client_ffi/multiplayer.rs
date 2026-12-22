use super::{CoreClient, CoreResult, SessionHandle, on_runtime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShareRole {
    Owner,
    Driver,
    Viewer,
    Unknown,
}

impl From<cielon_proto::ShareRole> for ShareRole {
    fn from(value: cielon_proto::ShareRole) -> Self {
        match value {
            cielon_proto::ShareRole::Owner => Self::Owner,
            cielon_proto::ShareRole::Driver => Self::Driver,
            cielon_proto::ShareRole::Viewer => Self::Viewer,
            cielon_proto::ShareRole::Unknown => Self::Unknown,
        }
    }
}

impl From<ShareRole> for cielon_proto::ShareRole {
    fn from(value: ShareRole) -> Self {
        match value {
            ShareRole::Owner => Self::Owner,
            ShareRole::Driver => Self::Driver,
            ShareRole::Viewer => Self::Viewer,
            ShareRole::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum OrgShareRole {
    None,
    Viewer,
    Driver,
    Unknown,
}

impl From<cielon_proto::OrgShareRole> for OrgShareRole {
    fn from(value: cielon_proto::OrgShareRole) -> Self {
        match value {
            cielon_proto::OrgShareRole::None => Self::None,
            cielon_proto::OrgShareRole::Viewer => Self::Viewer,
            cielon_proto::OrgShareRole::Driver => Self::Driver,
            cielon_proto::OrgShareRole::Unknown => Self::Unknown,
        }
    }
}

impl From<OrgShareRole> for cielon_proto::OrgShareRole {
    fn from(value: OrgShareRole) -> Self {
        match value {
            OrgShareRole::None => Self::None,
            OrgShareRole::Viewer => Self::Viewer,
            OrgShareRole::Driver => Self::Driver,
            OrgShareRole::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SessionHostKind {
    Local,
    PersonalCloud,
    OrgCloud,
    Unknown,
}

impl From<cielon_proto::SessionHostKind> for SessionHostKind {
    fn from(value: cielon_proto::SessionHostKind) -> Self {
        match value {
            cielon_proto::SessionHostKind::Local => Self::Local,
            cielon_proto::SessionHostKind::PersonalCloud => Self::PersonalCloud,
            cielon_proto::SessionHostKind::OrgCloud => Self::OrgCloud,
            cielon_proto::SessionHostKind::Unknown => Self::Unknown,
        }
    }
}

impl From<SessionHostKind> for cielon_proto::SessionHostKind {
    fn from(value: SessionHostKind) -> Self {
        match value {
            SessionHostKind::Local => Self::Local,
            SessionHostKind::PersonalCloud => Self::PersonalCloud,
            SessionHostKind::OrgCloud => Self::OrgCloud,
            SessionHostKind::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PresenceState {
    Viewing,
    Typing,
    Commenting,
    Left,
    Unknown,
}

impl From<cielon_proto::PresenceState> for PresenceState {
    fn from(value: cielon_proto::PresenceState) -> Self {
        match value {
            cielon_proto::PresenceState::Viewing => Self::Viewing,
            cielon_proto::PresenceState::Typing => Self::Typing,
            cielon_proto::PresenceState::Commenting => Self::Commenting,
            cielon_proto::PresenceState::Left => Self::Left,
            cielon_proto::PresenceState::Unknown => Self::Unknown,
        }
    }
}

impl From<PresenceState> for cielon_proto::PresenceState {
    fn from(value: PresenceState) -> Self {
        match value {
            PresenceState::Viewing => Self::Viewing,
            PresenceState::Typing => Self::Typing,
            PresenceState::Commenting => Self::Commenting,
            PresenceState::Left => Self::Left,
            PresenceState::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SubscriptionState {
    Loading,
    Ready,
    Disconnected,
    Failed,
    Unknown,
}

impl From<cielon_proto::SubscriptionState> for SubscriptionState {
    fn from(value: cielon_proto::SubscriptionState) -> Self {
        match value {
            cielon_proto::SubscriptionState::Loading => Self::Loading,
            cielon_proto::SubscriptionState::Ready => Self::Ready,
            cielon_proto::SubscriptionState::Disconnected => Self::Disconnected,
            cielon_proto::SubscriptionState::Failed => Self::Failed,
            cielon_proto::SubscriptionState::Unknown => Self::Unknown,
        }
    }
}

impl From<SubscriptionState> for cielon_proto::SubscriptionState {
    fn from(value: SubscriptionState) -> Self {
        match value {
            SubscriptionState::Loading => Self::Loading,
            SubscriptionState::Ready => Self::Ready,
            SubscriptionState::Disconnected => Self::Disconnected,
            SubscriptionState::Failed => Self::Failed,
            SubscriptionState::Unknown => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CloudScope {
    Personal,
    Org,
}

impl From<cielon_proto::CloudScope> for CloudScope {
    fn from(value: cielon_proto::CloudScope) -> Self {
        match value {
            cielon_proto::CloudScope::Personal => Self::Personal,
            cielon_proto::CloudScope::Org => Self::Org,
        }
    }
}

impl From<CloudScope> for cielon_proto::CloudScope {
    fn from(value: CloudScope) -> Self {
        match value {
            CloudScope::Personal => Self::Personal,
            CloudScope::Org => Self::Org,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SharedChatItem {
    pub chat_id: String,
    pub root_chat_id: String,
    pub org_id: String,
    pub title: String,
    pub owner_user_id: String,
    pub owner_name: Option<String>,
    pub owner_avatar: Option<String>,
    pub host_device_id: String,
    pub host_device_name: Option<String>,
    pub host_kind: SessionHostKind,
    pub role: ShareRole,
    pub org_role: OrgShareRole,
    pub space_id: Option<String>,
    pub repo_id: Option<String>,
    pub github_repo: Option<String>,
    pub branch: Option<String>,
    pub status: Option<String>,
    pub frozen: bool,
    pub read_only: bool,
    pub local_terminal_opt_in: bool,
    pub local_write_opt_in: bool,
    pub owner_only_approvals: bool,
    pub acl_version: u64,
    pub last_activity_at: i64,
    pub member_count: u32,
    #[uniffi(default = false)]
    pub supports_control_grants: bool,
    #[uniffi(default = false)]
    pub archived: bool,
    #[uniffi(default = None)]
    pub owner_driven_reason: Option<String>,
}

impl From<cielon_proto::SharedChatItem> for SharedChatItem {
    fn from(item: cielon_proto::SharedChatItem) -> Self {
        let read_only = item.is_read_only();
        Self {
            chat_id: item.chat_id,
            root_chat_id: item.root_chat_id,
            org_id: item.org_id,
            title: item.title,
            owner_user_id: item.owner_user_id,
            owner_name: item.owner_name,
            owner_avatar: item.owner_avatar,
            host_device_id: item.host_device_id,
            host_device_name: item.host_device_name,
            host_kind: item.host_kind.into(),
            role: item.role.into(),
            org_role: item.org_role.into(),
            space_id: item.space_id,
            repo_id: item.repo_id,
            github_repo: item.github_repo,
            branch: item.branch,
            status: item.status,
            frozen: item.frozen,
            read_only,
            local_terminal_opt_in: item.local_terminal_opt_in,
            local_write_opt_in: item.local_write_opt_in,
            owner_only_approvals: item.owner_only_approvals,
            acl_version: item.acl_version,
            last_activity_at: item.last_activity_at,
            member_count: item.member_count,
            supports_control_grants: false,
            archived: item.archived,
            owner_driven_reason: None,
        }
    }
}

fn normalize_owner_driven_reason(reason: Option<String>) -> Option<String> {
    reason.and_then(|raw| {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn populate_shared_chat_item(
    item: cielon_proto::SharedChatItem,
    owner_driven_reason: Option<String>,
    raw_supports_control_grants: bool,
    has_active_control_grant: bool,
) -> SharedChatItem {
    let owner_driven_reason = normalize_owner_driven_reason(owner_driven_reason);
    let supports_control_grants = owner_driven_reason.is_none() && raw_supports_control_grants;
    let mut ffi: SharedChatItem = item.into();
    ffi.owner_driven_reason = owner_driven_reason;
    ffi.supports_control_grants = supports_control_grants;
    if !ffi.frozen && !ffi.archived && supports_control_grants && has_active_control_grant {
        ffi.read_only = false;
    }
    ffi
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SessionComment {
    pub seq: u64,
    pub rev_seq: Option<u64>,
    pub id: String,
    pub chat_id: String,
    pub author_user_id: String,
    pub body: String,
    pub reply_to_message_id: Option<String>,
    pub mentions: Vec<String>,
    pub created_at: i64,
    pub edited_at: Option<i64>,
    pub deleted_at: Option<i64>,
}

impl From<cielon_proto::SessionComment> for SessionComment {
    fn from(c: cielon_proto::SessionComment) -> Self {
        Self {
            seq: c.seq,
            rev_seq: c.rev_seq,
            id: c.id,
            chat_id: c.chat_id,
            author_user_id: c.author_user_id,
            body: c.body,
            reply_to_message_id: c.reply_to_message_id,
            mentions: c.mentions,
            created_at: c.created_at,
            edited_at: c.edited_at,
            deleted_at: c.deleted_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PresenceMember {
    pub user_id: String,
    pub device_id: String,
    pub state: PresenceState,
    pub role: Option<ShareRole>,
    pub updated_at: i64,
    #[uniffi(default = None)]
    pub open_door: Option<bool>,
    #[uniffi(default = None)]
    pub typing_draft: Option<String>,
}

impl From<cielon_proto::PresenceMember> for PresenceMember {
    fn from(m: cielon_proto::PresenceMember) -> Self {
        Self {
            user_id: m.user_id,
            device_id: m.device_id,
            state: m.state.into(),
            role: m.role.map(Into::into),
            updated_at: m.updated_at,
            open_door: m.open_door,
            typing_draft: m.typing_draft,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OrgPolicies {
    pub allow_whole_org_share: bool,
    pub allow_local_host_drivers: bool,
    pub allow_local_vault_leases: bool,
    pub default_local_approval_owner_only: bool,
    pub org_cloud_enabled: bool,
    pub org_cloud_member_monthly_credit_cap: Option<u64>,
}

impl From<cielon_proto::OrgPolicies> for OrgPolicies {
    fn from(p: cielon_proto::OrgPolicies) -> Self {
        Self {
            allow_whole_org_share: p.allow_whole_org_share,
            allow_local_host_drivers: p.allow_local_host_drivers,
            allow_local_vault_leases: p.allow_local_vault_leases,
            default_local_approval_owner_only: p.default_local_approval_owner_only,
            org_cloud_enabled: p.org_cloud_enabled,
            org_cloud_member_monthly_credit_cap: p.org_cloud_member_monthly_credit_cap,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct OrgFeatures {
    pub multiplayer: bool,
    pub driving: bool,
    pub org_cloud: bool,
    pub org_catalog: bool,
}

impl From<cielon_proto::OrgFeatures> for OrgFeatures {
    fn from(f: cielon_proto::OrgFeatures) -> Self {
        Self {
            multiplayer: f.multiplayer,
            driving: f.driving,
            org_cloud: f.org_cloud,
            org_catalog: f.org_catalog,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ForkTarget {
    LocalSpace {
        space_id: String,
        branch: Option<String>,
        create_worktree: bool,
    },
    Cloud {
        repo_url: Option<String>,
        branch: Option<String>,
        scope: CloudScope,
    },
}

impl From<ForkTarget> for cielon_proto::ForkTarget {
    fn from(t: ForkTarget) -> Self {
        match t {
            ForkTarget::LocalSpace {
                space_id,
                branch,
                create_worktree,
            } => Self::LocalSpace {
                space_id,
                branch,
                create_worktree,
            },
            ForkTarget::Cloud {
                repo_url,
                branch,
                scope,
            } => Self::Cloud {
                repo_url,
                branch,
                scope: scope.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ForkChatResult {
    pub chat_id: String,
    pub source_chat_id: String,
    pub at_message_id: Option<String>,
    pub device_id: String,
    pub space_id: Option<String>,
    pub title: Option<String>,
    pub branch: Option<String>,
    pub forked_at_ms: i64,
    pub forked_by_user_id: Option<String>,
    pub copied_messages: u64,
}

impl From<cielon_proto::ForkChatResult> for ForkChatResult {
    fn from(r: cielon_proto::ForkChatResult) -> Self {
        Self {
            chat_id: r.chat_id,
            source_chat_id: r.forked_from.source_chat_id,
            at_message_id: r.forked_from.at_message_id,
            device_id: r.chat.device_id,
            space_id: r.chat.space_id,
            title: r.chat.title,
            branch: r.chat.branch,
            forked_at_ms: r.forked_from.forked_at_ms,
            forked_by_user_id: r.forked_from.forked_by_user_id,
            copied_messages: r.copied_messages as u64,
        }
    }
}

#[uniffi::export]
impl CoreClient {
    pub fn shared_chats(&self) -> Vec<SharedChatItem> {
        self.client
            .shared_chats()
            .into_iter()
            .map(|item| {
                let owner_driven_reason = self.client.share_owner_driven_reason(&item.chat_id);
                let raw_supports_control_grants =
                    self.client.share_supports_control_grants(&item.chat_id);
                let has_active_grant = self.client.active_control_grant(&item.chat_id).is_some();
                populate_shared_chat_item(
                    item,
                    owner_driven_reason,
                    raw_supports_control_grants,
                    has_active_grant,
                )
            })
            .collect()
    }

    pub fn shared_feed_state(&self) -> SubscriptionState {
        self.client.shared_feed_state().into()
    }

    pub fn org_policies(&self) -> OrgPolicies {
        self.client.org_policies().into()
    }

    pub fn org_features(&self) -> OrgFeatures {
        self.client.org_features().into()
    }

    pub async fn fork_chat(
        &self,
        source_chat_id: String,
        target: ForkTarget,
        at_message_id: Option<String>,
    ) -> CoreResult<ForkChatResult> {
        let client = self.client.clone();
        let proto_target: cielon_proto::ForkTarget = target.into();
        let result =
            on_runtime(async move { client.fork_chat(&source_chat_id, proto_target, at_message_id).await })
                .await?;
        Ok(result.into())
    }
}

#[uniffi::export]
impl SessionHandle {
    pub fn share_role(&self) -> ShareRole {
        self.inner.share_role().into()
    }

    pub fn is_read_only(&self) -> bool {
        self.inner.is_read_only()
    }

    pub fn is_frozen(&self) -> bool {
        self.inner.is_frozen()
    }

    pub fn is_archived(&self) -> bool {
        self.inner.is_archived()
    }

    pub fn share_removal_reason(&self) -> Option<String> {
        self.inner.share_removal_reason()
    }

    pub fn owner_driven_reason(&self) -> Option<String> {
        normalize_owner_driven_reason(self.inner.owner_driven_reason())
    }

    pub fn supports_control_grants(&self) -> bool {
        self.owner_driven_reason().is_none() && self.inner.supports_control_grants()
    }

    pub fn has_active_control_grant(&self) -> bool {
        self.inner.has_active_control_grant()
    }

    pub async fn refresh_control_grants(&self) -> CoreResult<bool> {
        let inner = self.inner.clone();
        on_runtime(async move {
            inner.refresh_control_grants().await?;
            Ok(inner.has_active_control_grant())
        })
        .await
    }

    pub fn host_kind(&self) -> SessionHostKind {
        self.inner.snapshot().host_kind.into()
    }

    pub fn presence(&self) -> Vec<PresenceMember> {
        self.inner
            .presence()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn comments(&self) -> Vec<SessionComment> {
        self.inner
            .comments()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    pub fn comments_state(&self) -> SubscriptionState {
        self.inner.snapshot().comments_state.into()
    }

    pub async fn post_comment(
        &self,
        body: String,
        reply_to_message_id: Option<String>,
    ) -> CoreResult<SessionComment> {
        let inner = self.inner.clone();
        let comment =
            on_runtime(async move { inner.post_comment(body, reply_to_message_id).await }).await?;
        Ok(comment.into())
    }

    pub async fn edit_comment(
        &self,
        comment_id: String,
        body: String,
    ) -> CoreResult<SessionComment> {
        let inner = self.inner.clone();
        let comment =
            on_runtime(async move { inner.edit_comment(comment_id, body).await }).await?;
        Ok(comment.into())
    }

    pub async fn delete_comment(&self, comment_id: String) -> CoreResult<()> {
        let inner = self.inner.clone();
        on_runtime(async move { inner.delete_comment(comment_id).await }).await
    }

    pub async fn set_presence(&self, state: PresenceState) -> CoreResult<()> {
        let inner = self.inner.clone();
        let proto_state: cielon_proto::PresenceState = state.into();
        on_runtime(async move { inner.set_presence(proto_state).await }).await
    }

    pub async fn set_presence_update(
        &self,
        state: PresenceState,
        open_door: Option<bool>,
        typing_draft: Option<String>,
    ) -> CoreResult<()> {
        let inner = self.inner.clone();
        let proto_state: cielon_proto::PresenceState = state.into();
        let draft = typing_draft.map(Some);
        on_runtime(async move { inner.set_presence_update(proto_state, open_door, draft).await })
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::client_ffi::{
        BusyPolicy, ClientEvent, ClientListener, CoreConfig, CoreError, Credentials, DemoFixture,
        DemoOptions, SendRequest, StreamSpeed, TranscriptScale,
    };

    struct NoopListener;
    impl ClientListener for NoopListener {
        fn on_event(&self, _event: ClientEvent) {}
    }

    fn demo_core_client(dir: &std::path::Path) -> Arc<CoreClient> {
        CoreClient::new(
            CoreConfig {
                edge_url: "https://edge.invalid".into(),
                data_dir: dir.to_string_lossy().into_owned(),
                device_id: "ios-mobile-test".into(),
                device_name: "Test iPhone".into(),
                platform: "ios".into(),
                app_version: "0.3.30".into(),
                relay_layer: false,
            },
            Credentials::Demo {
                options: DemoOptions {
                    fixture: DemoFixture::Standard,
                    transcript_scale: TranscriptScale::Normal,
                    stream_speed: StreamSpeed::Fast,
                    long_reply: false,
                },
            },
            Arc::new(NoopListener),
        )
        .unwrap()
    }

    #[test]
    fn uniffi_multiplayer_enum_and_record_conversions_round_trip() {
        for r in [
            cielon_proto::ShareRole::Owner,
            cielon_proto::ShareRole::Driver,
            cielon_proto::ShareRole::Viewer,
            cielon_proto::ShareRole::Unknown,
        ] {
            let ffi: ShareRole = r.into();
            assert_eq!(cielon_proto::ShareRole::from(ffi), r);
        }
        for o in [
            cielon_proto::OrgShareRole::None,
            cielon_proto::OrgShareRole::Viewer,
            cielon_proto::OrgShareRole::Driver,
            cielon_proto::OrgShareRole::Unknown,
        ] {
            let ffi: OrgShareRole = o.into();
            assert_eq!(cielon_proto::OrgShareRole::from(ffi), o);
        }
        for k in [
            cielon_proto::SessionHostKind::Local,
            cielon_proto::SessionHostKind::PersonalCloud,
            cielon_proto::SessionHostKind::OrgCloud,
            cielon_proto::SessionHostKind::Unknown,
        ] {
            let ffi: SessionHostKind = k.into();
            assert_eq!(cielon_proto::SessionHostKind::from(ffi), k);
        }
        for p in [
            cielon_proto::PresenceState::Viewing,
            cielon_proto::PresenceState::Typing,
            cielon_proto::PresenceState::Commenting,
            cielon_proto::PresenceState::Left,
            cielon_proto::PresenceState::Unknown,
        ] {
            let ffi: PresenceState = p.into();
            assert_eq!(cielon_proto::PresenceState::from(ffi), p);
        }
        for s in [
            cielon_proto::SubscriptionState::Loading,
            cielon_proto::SubscriptionState::Ready,
            cielon_proto::SubscriptionState::Disconnected,
            cielon_proto::SubscriptionState::Failed,
            cielon_proto::SubscriptionState::Unknown,
        ] {
            let ffi: SubscriptionState = s.into();
            assert_eq!(cielon_proto::SubscriptionState::from(ffi), s);
        }
        for scope in [
            cielon_proto::CloudScope::Personal,
            cielon_proto::CloudScope::Org,
        ] {
            let ffi: CloudScope = scope.into();
            assert_eq!(cielon_proto::CloudScope::from(ffi), scope);
        }

        let local_target = ForkTarget::LocalSpace {
            space_id: "sp1".into(),
            branch: Some("main".into()),
            create_worktree: true,
        };
        assert_eq!(
            cielon_proto::ForkTarget::from(local_target),
            cielon_proto::ForkTarget::LocalSpace {
                space_id: "sp1".into(),
                branch: Some("main".into()),
                create_worktree: true,
            }
        );

        let cloud_target = ForkTarget::Cloud {
            repo_url: Some("https://github.com/acme/repo".into()),
            branch: None,
            scope: CloudScope::Org,
        };
        assert_eq!(
            cielon_proto::ForkTarget::from(cloud_target),
            cielon_proto::ForkTarget::Cloud {
                repo_url: Some("https://github.com/acme/repo".into()),
                branch: None,
                scope: cielon_proto::CloudScope::Org,
            }
        );

        let item = cielon_proto::SharedChatItem {
            chat_id: "c1".into(),
            root_chat_id: "c1".into(),
            org_id: "org-1".into(),
            title: "Rollout".into(),
            owner_user_id: "u1".into(),
            owner_name: Some("Maya".into()),
            owner_avatar: None,
            host_device_id: "d1".into(),
            host_device_name: Some("Mac".into()),
            host_kind: cielon_proto::SessionHostKind::Local,
            role: cielon_proto::ShareRole::Viewer,
            org_role: cielon_proto::OrgShareRole::Viewer,
            space_id: Some("sp1".into()),
            repo_id: None,
            github_repo: Some("acme/repo".into()),
            branch: Some("main".into()),
            status: Some("idle".into()),
            frozen: false,
            archived: false,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            acl_version: 5,
            last_activity_at: 12345,
            member_count: 3,
        };
        let ffi_item: SharedChatItem = item.into();
        assert_eq!(ffi_item.role, ShareRole::Viewer);
        assert!(ffi_item.read_only);
        assert_eq!(ffi_item.host_kind, SessionHostKind::Local);
        assert_eq!(ffi_item.member_count, 3);
        assert!(!ffi_item.supports_control_grants);
        assert_eq!(ffi_item.owner_driven_reason, None);

        let member = cielon_proto::PresenceMember {
            user_id: "u1".into(),
            device_id: "mac-1".into(),
            state: cielon_proto::PresenceState::Typing,
            role: Some(cielon_proto::ShareRole::Owner),
            updated_at: 42,
            viewport: None,
            pointer: None,
            open_door: Some(true),
            typing_draft: Some("draft text".into()),
        };
        let ffi_member: PresenceMember = member.into();
        assert_eq!(ffi_member.open_door, Some(true));
        assert_eq!(ffi_member.typing_draft.as_deref(), Some("draft text"));
    }

    #[test]
    fn core_client_and_session_handle_multiplayer_demo_flows() {
        let dir = std::env::temp_dir().join(format!("cielon-mobile-mp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let client = demo_core_client(&dir);

        assert_eq!(client.shared_feed_state(), SubscriptionState::Ready);
        let policies = client.org_policies();
        assert!(policies.org_cloud_enabled);
        assert!(policies.allow_whole_org_share);
        assert_eq!(
            client.org_features(),
            OrgFeatures {
                multiplayer: true,
                driving: true,
                org_cloud: true,
                org_catalog: true,
            }
        );

        let shared = client.shared_chats();
        assert_eq!(shared.len(), 2);
        assert!(shared.iter().all(|item| item.supports_control_grants));
        assert!(shared.iter().all(|item| item.owner_driven_reason.is_none()));

        let viewer = client
            .open_session("demo-shared-local-viewer".into())
            .unwrap();
        assert_eq!(viewer.share_role(), ShareRole::Viewer);
        assert_eq!(viewer.owner_driven_reason(), None);
        assert!(viewer.supports_control_grants());
        assert!(!viewer.has_active_control_grant());
        assert!(viewer.is_read_only());
        assert!(!viewer.is_frozen());
        assert_eq!(viewer.host_kind(), SessionHostKind::Local);
        assert_eq!(viewer.comments_state(), SubscriptionState::Ready);
        assert_eq!(viewer.presence().len(), 3);
        assert_eq!(viewer.comments().len(), 2);

        let err = viewer
            .send(SendRequest {
                text: "blocked".into(),
                busy: BusyPolicy::Queue,
                attachments: Vec::new(),
                worktree: None,
            })
            .unwrap_err();
        assert!(matches!(err, CoreError::HostError { message } if message.starts_with("read_only")));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            viewer
                .set_presence_update(
                    PresenceState::Typing,
                    Some(true),
                    Some("drafting fix".into()),
                )
                .await
                .unwrap();
            assert!(viewer.presence().iter().any(|m| {
                m.device_id == "ios-mobile-test"
                    && m.state == PresenceState::Typing
                    && m.open_door == Some(true)
                    && m.typing_draft.as_deref() == Some("drafting fix")
            }));

            viewer
                .set_presence(PresenceState::Commenting)
                .await
                .unwrap();
            assert!(viewer.presence().iter().any(|m| {
                m.device_id == "ios-mobile-test"
                    && m.state == PresenceState::Commenting
                    && m.open_door == Some(true)
                    && m.typing_draft.is_none()
            }));

            // Active control grant unlocks read_only on Viewer session & SharedChatItem.
            let grant = cielon_proto::ControlGrant {
                seq: 1,
                rev_seq: None,
                id: "ffi-grant-1".into(),
                chat_id: "demo-shared-local-viewer".into(),
                requester_user_id: client.client.user_id().to_owned(),
                scope: cielon_proto::ControlGrantScope::Session,
                status: cielon_proto::ControlGrantStatus::Approved,
                created_at: 100,
                updated_at: 100,
                ..Default::default()
            };
            assert!(viewer.inner.merge_control_grants(vec![grant.clone()]));
            assert!(viewer.has_active_control_grant());
            assert!(!viewer.is_read_only());
            assert!(
                client
                    .shared_chats()
                    .iter()
                    .find(|s| s.chat_id == "demo-shared-local-viewer")
                    .is_some_and(|s| !s.read_only && s.supports_control_grants)
            );
            assert!(viewer.refresh_control_grants().await.unwrap());
            assert!(
                viewer
                    .send(SendRequest {
                        text: "allowed under grant".into(),
                        busy: BusyPolicy::Queue,
                        attachments: Vec::new(),
                        worktree: None,
                    })
                    .is_ok()
            );
            let revoked = cielon_proto::ControlGrant {
                rev_seq: Some(2),
                status: cielon_proto::ControlGrantStatus::Revoked,
                ..grant
            };
            assert!(viewer.inner.merge_control_grants(vec![revoked]));
            assert!(!viewer.has_active_control_grant());
            assert!(viewer.is_read_only());

            let note = viewer
                .post_comment("FFI note".into(), Some("dslv-m1".into()))
                .await
                .unwrap();
            assert_eq!(note.body, "FFI note");
            assert_eq!(viewer.comments().len(), 3);

            let edited = viewer
                .edit_comment(note.id.clone(), "FFI note updated".into())
                .await
                .unwrap();
            assert_eq!(edited.body, "FFI note updated");

            viewer.delete_comment(note.id.clone()).await.unwrap();
            assert!(
                viewer
                    .comments()
                    .into_iter()
                    .find(|c| c.id == note.id)
                    .is_some_and(|c| c.deleted_at.is_some())
            );

            let forked = client
                .fork_chat(
                    "demo-shared-cloud-driver".into(),
                    ForkTarget::Cloud {
                        repo_url: None,
                        branch: Some("fork/mobile".into()),
                        scope: CloudScope::Org,
                    },
                    None,
                )
                .await
                .unwrap();
            assert_eq!(forked.source_chat_id, "demo-shared-cloud-driver");
            assert_eq!(forked.copied_messages, 2);
            assert!(forked.title.as_deref().is_some_and(|t| t.starts_with("Fork of ")));
        });

        let driver = client
            .open_session("demo-shared-cloud-driver".into())
            .unwrap();
        assert_eq!(driver.share_role(), ShareRole::Driver);
        assert!(!driver.is_read_only());
        assert!(!driver.is_archived());
        assert_eq!(driver.share_removal_reason(), None);
        assert_eq!(driver.owner_driven_reason(), None);
        assert_eq!(driver.host_kind(), SessionHostKind::OrgCloud);
        assert!(shared.iter().all(|item| !item.archived));

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn proto_shared_item(chat_id: &str, role: cielon_proto::ShareRole) -> cielon_proto::SharedChatItem {
        cielon_proto::SharedChatItem {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            title: format!("Chat {chat_id}"),
            owner_user_id: "user-owner".into(),
            owner_name: Some("Maya".into()),
            owner_avatar: None,
            host_device_id: "dev-mac".into(),
            host_device_name: Some("Maya's Mac".into()),
            host_kind: cielon_proto::SessionHostKind::Local,
            role,
            org_role: cielon_proto::OrgShareRole::Viewer,
            space_id: Some("sp-1".into()),
            repo_id: None,
            github_repo: Some("acme/app".into()),
            branch: Some("main".into()),
            status: Some("idle".into()),
            frozen: false,
            archived: false,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            acl_version: 2,
            last_activity_at: 1_700_000_000_000,
            member_count: 2,
        }
    }

    #[test]
    fn owner_driven_reason_populates_and_disables_control_grants_on_shared_chat_item() {
        for reason in [
            "antigravity_consumer_oauth",
            "codex_consumer_oauth",
            "claude_consumer_oauth",
            "provider_tos_owner_only",
        ] {
            let viewer = populate_shared_chat_item(
                proto_shared_item("chat-viewer", cielon_proto::ShareRole::Viewer),
                Some(reason.to_owned()),
                true,
                true,
            );
            assert_eq!(viewer.owner_driven_reason.as_deref(), Some(reason));
            assert!(
                !viewer.supports_control_grants,
                "owner_driven_reason={reason} must disable supports_control_grants"
            );
            assert!(
                viewer.read_only,
                "owner_driven_reason={reason} must prevent active grants from unlocking viewer read_only"
            );

            let driver = populate_shared_chat_item(
                proto_shared_item("chat-driver", cielon_proto::ShareRole::Driver),
                Some(reason.to_owned()),
                true,
                false,
            );
            assert_eq!(driver.role, ShareRole::Driver);
            assert_eq!(driver.owner_driven_reason.as_deref(), Some(reason));
            assert!(!driver.supports_control_grants);
        }

        // Blank/whitespace reason normalizes to None and keeps control grants enabled.
        let unlocked = populate_shared_chat_item(
            proto_shared_item("chat-normal", cielon_proto::ShareRole::Viewer),
            Some("   ".into()),
            true,
            true,
        );
        assert_eq!(unlocked.owner_driven_reason, None);
        assert!(unlocked.supports_control_grants);
        assert!(!unlocked.read_only);
    }

    fn sha1_digest(data: &[u8]) -> [u8; 20] {
        let mut h0: u32 = 0x67452301;
        let mut h1: u32 = 0xEFCDAB89;
        let mut h2: u32 = 0x98BADCFE;
        let mut h3: u32 = 0x10325476;
        let mut h4: u32 = 0xC3D2E1F0;

        let mut msg = data.to_vec();
        let bit_len = (data.len() as u64) * 8;
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_be_bytes());

        for chunk in msg.chunks_exact(64) {
            let mut w = [0u32; 80];
            for (i, word) in chunk.chunks_exact(4).enumerate() {
                w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            }
            for i in 16..80 {
                w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
            }
            let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
            for (i, &wi) in w.iter().enumerate() {
                let (f, k) = match i {
                    0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                    20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                    40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                    _ => (b ^ c ^ d, 0xCA62C1D6),
                };
                let temp = a
                    .rotate_left(5)
                    .wrapping_add(f)
                    .wrapping_add(e)
                    .wrapping_add(k)
                    .wrapping_add(wi);
                e = d;
                d = c;
                c = b.rotate_left(30);
                b = a;
                a = temp;
            }
            h0 = h0.wrapping_add(a);
            h1 = h1.wrapping_add(b);
            h2 = h2.wrapping_add(c);
            h3 = h3.wrapping_add(d);
            h4 = h4.wrapping_add(e);
        }

        let mut out = [0u8; 20];
        for (i, h) in [h0, h1, h2, h3, h4].iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&h.to_be_bytes());
        }
        out
    }

    fn base64_encode(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    fn encode_ws_text_frame(payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(payload.len() + 10);
        frame.push(0x81); // FIN + text frame
        if payload.len() < 126 {
            frame.push(payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            frame.push(126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn live_core_client_and_session_handle_expose_owner_driven_reason_and_disable_control_grants() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let (edge_url, server_task) = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let hello = serde_json::json!({
                "type": "hello",
                "orgId": "org-1",
                "policies": {
                    "allowWholeOrgShare": true,
                    "allowLocalHostDrivers": true,
                    "allowLocalVaultLeases": false,
                    "defaultLocalApprovalOwnerOnly": true,
                    "orgCloudEnabled": true,
                },
                "features": {
                    "multiplayer": true,
                    "driving": true,
                    "orgCloud": true,
                    "orgCatalog": true,
                },
                "shares": [
                    {
                        "chatId": "chat-agy-viewer",
                        "rootChatId": "chat-agy-viewer",
                        "orgId": "org-1",
                        "ownerUserId": "user-owner",
                        "hostDeviceId": "mac-owner",
                        "hostKind": "local",
                        "title": "Antigravity OAuth session",
                        "orgRole": "viewer",
                        "localTerminalOptIn": false,
                        "localWriteOptIn": false,
                        "ownerOnlyApprovals": true,
                        "frozen": false,
                        "archived": false,
                        "aclVersion": 1,
                        "updatedAt": 1_700_000_000_000_i64,
                        "role": "viewer",
                        "members": [
                            { "userId": "user-owner", "role": "owner", "invitedBy": "user-owner", "createdAt": 1000 },
                            { "userId": "user-guest", "role": "viewer", "invitedBy": "user-owner", "createdAt": 2000 }
                        ],
                        "supportsControlGrants": true,
                        "ownerDrivenReason": "antigravity_consumer_oauth"
                    },
                    {
                        "chatId": "chat-codex-driver",
                        "rootChatId": "chat-codex-driver",
                        "orgId": "org-1",
                        "ownerUserId": "user-owner",
                        "hostDeviceId": "mac-owner",
                        "hostKind": "local",
                        "title": "Codex OAuth preserved driver",
                        "orgRole": "viewer",
                        "localTerminalOptIn": false,
                        "localWriteOptIn": false,
                        "ownerOnlyApprovals": true,
                        "frozen": false,
                        "archived": false,
                        "aclVersion": 2,
                        "updatedAt": 1_700_000_000_500_i64,
                        "role": "driver",
                        "members": [
                            { "userId": "user-owner", "role": "owner", "invitedBy": "user-owner", "createdAt": 1000 },
                            { "userId": "user-guest", "role": "driver", "invitedBy": "user-owner", "createdAt": 2000 }
                        ],
                        "supportsControlGrants": true,
                        "ownerDrivenReason": "codex_consumer_oauth"
                    },
                    {
                        "chatId": "chat-api-key-viewer",
                        "rootChatId": "chat-api-key-viewer",
                        "orgId": "org-1",
                        "ownerUserId": "user-owner",
                        "hostDeviceId": "mac-owner",
                        "hostKind": "local",
                        "title": "API key shared session",
                        "orgRole": "viewer",
                        "localTerminalOptIn": false,
                        "localWriteOptIn": false,
                        "ownerOnlyApprovals": true,
                        "frozen": false,
                        "archived": false,
                        "aclVersion": 1,
                        "updatedAt": 1_700_000_000_250_i64,
                        "role": "viewer",
                        "members": [
                            { "userId": "user-owner", "role": "owner", "invitedBy": "user-owner", "createdAt": 1000 },
                            { "userId": "user-guest", "role": "viewer", "invitedBy": "user-owner", "createdAt": 2000 }
                        ],
                        "supportsControlGrants": true
                    }
                ],
                "revocationEpoch": 0,
                "unreadNotifications": [],
                "signingKeys": [],
                "catalogItems": []
            })
            .to_string();

            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let hello = hello.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 4096];
                        let Ok(n) = socket.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        let key = req.lines().find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("sec-websocket-key")
                                .then(|| v.trim().to_owned())
                        });
                        if first_line.contains("/org/") && first_line.contains("/ws") {
                            if let Some(ws_key) = key {
                                let accept = base64_encode(&sha1_digest(
                                    format!("{ws_key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11")
                                        .as_bytes(),
                                ));
                                let response = format!(
                                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                                );
                                if socket.write_all(response.as_bytes()).await.is_err() {
                                    return;
                                }
                                let frame = encode_ws_text_frame(hello.as_bytes());
                                if socket.write_all(&frame).await.is_err() {
                                    return;
                                }
                                let mut sink = [0u8; 256];
                                loop {
                                    match socket.read(&mut sink).await {
                                        Ok(0) | Err(_) => break,
                                        Ok(_) => {}
                                    }
                                }
                            }
                        } else {
                            let _ = socket
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    });
                }
            });
            (format!("http://{addr}"), task)
        });

        let dir = std::env::temp_dir().join(format!(
            "cielon-mobile-mp-odr-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let client = CoreClient::new(
            CoreConfig {
                edge_url,
                data_dir: dir.to_string_lossy().into_owned(),
                device_id: "ios-live-odr-test".into(),
                device_name: "Test iPhone".into(),
                platform: "ios".into(),
                app_version: "0.3.30".into(),
                relay_layer: false,
            },
            Credentials::Dev {
                user_id: "user-guest".into(),
                org_id: "org-1".into(),
            },
            Arc::new(NoopListener),
        )
        .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if client.shared_feed_state() == SubscriptionState::Ready
                && client.shared_chats().len() == 3
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }

        let shared = client.shared_chats();
        assert_eq!(shared.len(), 3, "expected all 3 mock org shares to sync");

        let agy_item = shared
            .iter()
            .find(|s| s.chat_id == "chat-agy-viewer")
            .unwrap();
        assert_eq!(
            agy_item.owner_driven_reason.as_deref(),
            Some("antigravity_consumer_oauth")
        );
        assert!(!agy_item.supports_control_grants);
        assert!(agy_item.read_only);

        let codex_item = shared
            .iter()
            .find(|s| s.chat_id == "chat-codex-driver")
            .unwrap();
        assert_eq!(codex_item.role, ShareRole::Driver);
        assert_eq!(
            codex_item.owner_driven_reason.as_deref(),
            Some("codex_consumer_oauth")
        );
        assert!(!codex_item.supports_control_grants);

        let normal_item = shared
            .iter()
            .find(|s| s.chat_id == "chat-api-key-viewer")
            .unwrap();
        assert_eq!(normal_item.owner_driven_reason, None);
        assert!(normal_item.supports_control_grants);

        let agy_session = client.open_session("chat-agy-viewer".into()).unwrap();
        assert_eq!(
            agy_session.owner_driven_reason().as_deref(),
            Some("antigravity_consumer_oauth")
        );
        assert!(!agy_session.supports_control_grants());
        assert!(agy_session.is_read_only());

        // Even if an approved control grant is merged for an owner-driven share, it must stay blocked.
        let grant = cielon_proto::ControlGrant {
            seq: 1,
            rev_seq: Some(1),
            id: "cg-blocked".into(),
            chat_id: "chat-agy-viewer".into(),
            requester_user_id: "user-guest".into(),
            scope: cielon_proto::ControlGrantScope::Session,
            status: cielon_proto::ControlGrantStatus::Approved,
            created_at: 100,
            updated_at: 100,
            ..Default::default()
        };
        assert!(agy_session.inner.merge_control_grants(vec![grant]));
        assert!(!agy_session.has_active_control_grant());
        assert!(agy_session.is_read_only());
        assert!(
            client
                .shared_chats()
                .iter()
                .find(|s| s.chat_id == "chat-agy-viewer")
                .is_some_and(|s| s.read_only && !s.supports_control_grants)
        );

        let codex_session = client.open_session("chat-codex-driver".into()).unwrap();
        assert_eq!(codex_session.share_role(), ShareRole::Driver);
        assert_eq!(
            codex_session.owner_driven_reason().as_deref(),
            Some("codex_consumer_oauth")
        );
        assert!(!codex_session.supports_control_grants());

        client.shutdown();
        server_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
