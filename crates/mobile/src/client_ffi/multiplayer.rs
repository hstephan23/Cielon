use super::{CoreClient, CoreResult, SessionHandle, on_runtime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShareRole {
    Owner,
    Driver,
    Viewer,
    Unknown,
}

impl From<zeron_proto::ShareRole> for ShareRole {
    fn from(value: zeron_proto::ShareRole) -> Self {
        match value {
            zeron_proto::ShareRole::Owner => Self::Owner,
            zeron_proto::ShareRole::Driver => Self::Driver,
            zeron_proto::ShareRole::Viewer => Self::Viewer,
            zeron_proto::ShareRole::Unknown => Self::Unknown,
        }
    }
}

impl From<ShareRole> for zeron_proto::ShareRole {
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

impl From<zeron_proto::OrgShareRole> for OrgShareRole {
    fn from(value: zeron_proto::OrgShareRole) -> Self {
        match value {
            zeron_proto::OrgShareRole::None => Self::None,
            zeron_proto::OrgShareRole::Viewer => Self::Viewer,
            zeron_proto::OrgShareRole::Driver => Self::Driver,
            zeron_proto::OrgShareRole::Unknown => Self::Unknown,
        }
    }
}

impl From<OrgShareRole> for zeron_proto::OrgShareRole {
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

impl From<zeron_proto::SessionHostKind> for SessionHostKind {
    fn from(value: zeron_proto::SessionHostKind) -> Self {
        match value {
            zeron_proto::SessionHostKind::Local => Self::Local,
            zeron_proto::SessionHostKind::PersonalCloud => Self::PersonalCloud,
            zeron_proto::SessionHostKind::OrgCloud => Self::OrgCloud,
            zeron_proto::SessionHostKind::Unknown => Self::Unknown,
        }
    }
}

impl From<SessionHostKind> for zeron_proto::SessionHostKind {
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

impl From<zeron_proto::PresenceState> for PresenceState {
    fn from(value: zeron_proto::PresenceState) -> Self {
        match value {
            zeron_proto::PresenceState::Viewing => Self::Viewing,
            zeron_proto::PresenceState::Typing => Self::Typing,
            zeron_proto::PresenceState::Commenting => Self::Commenting,
            zeron_proto::PresenceState::Left => Self::Left,
            zeron_proto::PresenceState::Unknown => Self::Unknown,
        }
    }
}

impl From<PresenceState> for zeron_proto::PresenceState {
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

impl From<zeron_proto::SubscriptionState> for SubscriptionState {
    fn from(value: zeron_proto::SubscriptionState) -> Self {
        match value {
            zeron_proto::SubscriptionState::Loading => Self::Loading,
            zeron_proto::SubscriptionState::Ready => Self::Ready,
            zeron_proto::SubscriptionState::Disconnected => Self::Disconnected,
            zeron_proto::SubscriptionState::Failed => Self::Failed,
            zeron_proto::SubscriptionState::Unknown => Self::Unknown,
        }
    }
}

impl From<SubscriptionState> for zeron_proto::SubscriptionState {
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

impl From<zeron_proto::CloudScope> for CloudScope {
    fn from(value: zeron_proto::CloudScope) -> Self {
        match value {
            zeron_proto::CloudScope::Personal => Self::Personal,
            zeron_proto::CloudScope::Org => Self::Org,
        }
    }
}

impl From<CloudScope> for zeron_proto::CloudScope {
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
}

impl From<zeron_proto::SharedChatItem> for SharedChatItem {
    fn from(item: zeron_proto::SharedChatItem) -> Self {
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
        }
    }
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

impl From<zeron_proto::SessionComment> for SessionComment {
    fn from(c: zeron_proto::SessionComment) -> Self {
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

impl From<zeron_proto::PresenceMember> for PresenceMember {
    fn from(m: zeron_proto::PresenceMember) -> Self {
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

impl From<zeron_proto::OrgPolicies> for OrgPolicies {
    fn from(p: zeron_proto::OrgPolicies) -> Self {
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

impl From<zeron_proto::OrgFeatures> for OrgFeatures {
    fn from(f: zeron_proto::OrgFeatures) -> Self {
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

impl From<ForkTarget> for zeron_proto::ForkTarget {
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

impl From<zeron_proto::ForkChatResult> for ForkChatResult {
    fn from(r: zeron_proto::ForkChatResult) -> Self {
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
                let supports_control_grants =
                    self.client.share_supports_control_grants(&item.chat_id);
                let mut ffi: SharedChatItem = item.into();
                ffi.supports_control_grants = supports_control_grants;
                if !ffi.frozen
                    && !ffi.archived
                    && supports_control_grants
                    && self.client.active_control_grant(&ffi.chat_id).is_some()
                {
                    ffi.read_only = false;
                }
                ffi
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
        let proto_target: zeron_proto::ForkTarget = target.into();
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

    pub fn supports_control_grants(&self) -> bool {
        self.inner.supports_control_grants()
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
        let proto_state: zeron_proto::PresenceState = state.into();
        on_runtime(async move { inner.set_presence(proto_state).await }).await
    }

    pub async fn set_presence_update(
        &self,
        state: PresenceState,
        open_door: Option<bool>,
        typing_draft: Option<String>,
    ) -> CoreResult<()> {
        let inner = self.inner.clone();
        let proto_state: zeron_proto::PresenceState = state.into();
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
            zeron_proto::ShareRole::Owner,
            zeron_proto::ShareRole::Driver,
            zeron_proto::ShareRole::Viewer,
            zeron_proto::ShareRole::Unknown,
        ] {
            let ffi: ShareRole = r.into();
            assert_eq!(zeron_proto::ShareRole::from(ffi), r);
        }
        for o in [
            zeron_proto::OrgShareRole::None,
            zeron_proto::OrgShareRole::Viewer,
            zeron_proto::OrgShareRole::Driver,
            zeron_proto::OrgShareRole::Unknown,
        ] {
            let ffi: OrgShareRole = o.into();
            assert_eq!(zeron_proto::OrgShareRole::from(ffi), o);
        }
        for k in [
            zeron_proto::SessionHostKind::Local,
            zeron_proto::SessionHostKind::PersonalCloud,
            zeron_proto::SessionHostKind::OrgCloud,
            zeron_proto::SessionHostKind::Unknown,
        ] {
            let ffi: SessionHostKind = k.into();
            assert_eq!(zeron_proto::SessionHostKind::from(ffi), k);
        }
        for p in [
            zeron_proto::PresenceState::Viewing,
            zeron_proto::PresenceState::Typing,
            zeron_proto::PresenceState::Commenting,
            zeron_proto::PresenceState::Left,
            zeron_proto::PresenceState::Unknown,
        ] {
            let ffi: PresenceState = p.into();
            assert_eq!(zeron_proto::PresenceState::from(ffi), p);
        }
        for s in [
            zeron_proto::SubscriptionState::Loading,
            zeron_proto::SubscriptionState::Ready,
            zeron_proto::SubscriptionState::Disconnected,
            zeron_proto::SubscriptionState::Failed,
            zeron_proto::SubscriptionState::Unknown,
        ] {
            let ffi: SubscriptionState = s.into();
            assert_eq!(zeron_proto::SubscriptionState::from(ffi), s);
        }
        for scope in [
            zeron_proto::CloudScope::Personal,
            zeron_proto::CloudScope::Org,
        ] {
            let ffi: CloudScope = scope.into();
            assert_eq!(zeron_proto::CloudScope::from(ffi), scope);
        }

        let local_target = ForkTarget::LocalSpace {
            space_id: "sp1".into(),
            branch: Some("main".into()),
            create_worktree: true,
        };
        assert_eq!(
            zeron_proto::ForkTarget::from(local_target),
            zeron_proto::ForkTarget::LocalSpace {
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
            zeron_proto::ForkTarget::from(cloud_target),
            zeron_proto::ForkTarget::Cloud {
                repo_url: Some("https://github.com/acme/repo".into()),
                branch: None,
                scope: zeron_proto::CloudScope::Org,
            }
        );

        let item = zeron_proto::SharedChatItem {
            chat_id: "c1".into(),
            root_chat_id: "c1".into(),
            org_id: "org-1".into(),
            title: "Rollout".into(),
            owner_user_id: "u1".into(),
            owner_name: Some("Maya".into()),
            owner_avatar: None,
            host_device_id: "d1".into(),
            host_device_name: Some("Mac".into()),
            host_kind: zeron_proto::SessionHostKind::Local,
            role: zeron_proto::ShareRole::Viewer,
            org_role: zeron_proto::OrgShareRole::Viewer,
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

        let member = zeron_proto::PresenceMember {
            user_id: "u1".into(),
            device_id: "mac-1".into(),
            state: zeron_proto::PresenceState::Typing,
            role: Some(zeron_proto::ShareRole::Owner),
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
        let dir = std::env::temp_dir().join(format!("zeron-mobile-mp-{}", std::process::id()));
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

        let viewer = client
            .open_session("demo-shared-local-viewer".into())
            .unwrap();
        assert_eq!(viewer.share_role(), ShareRole::Viewer);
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
            let grant = zeron_proto::ControlGrant {
                seq: 1,
                rev_seq: None,
                id: "ffi-grant-1".into(),
                chat_id: "demo-shared-local-viewer".into(),
                requester_user_id: client.client.user_id().to_owned(),
                scope: zeron_proto::ControlGrantScope::Session,
                status: zeron_proto::ControlGrantStatus::Approved,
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
            let revoked = zeron_proto::ControlGrant {
                rev_seq: Some(2),
                status: zeron_proto::ControlGrantStatus::Revoked,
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
        assert_eq!(driver.host_kind(), SessionHostKind::OrgCloud);
        assert!(shared.iter().all(|item| !item.archived));

        client.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
