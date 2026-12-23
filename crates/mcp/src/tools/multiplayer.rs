use serde::Deserialize;
use serde_json::{Value, json};
use cielon_proto::{OrgFeatures, OrgPolicies, OrgShareRole, ShareRole, ShareSummary, SubscriptionState};
use cielon_rpc::RpcError;

use super::{ToolDef, Tools};

pub(super) const LIST_SHARED_CHATS: &str = "list_shared_chats";
pub(super) const GET_ORG_POLICIES: &str = "get_org_policies";

pub(super) const NAMES: [&str; 2] = [LIST_SHARED_CHATS, GET_ORG_POLICIES];

const MAX_LIMIT: usize = 100;
const DEFAULT_LIMIT: usize = 50;

pub(super) fn catalog() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: LIST_SHARED_CHATS,
            description: "List shared chats visible to the originating user in the active org. During a shared Driver turn, including delegated work, results are limited to the originating share.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "filter": {
                        "type": "string",
                        "enum": ["all", "shared_with_me", "org_wide"],
                        "default": "all",
                        "description": "all (default), shared_with_me (explicit non-owner shares with orgRole none), or org_wide (orgRole != none)."
                    },
                    "role": {
                        "type": "string",
                        "enum": ["owner", "driver", "viewer"],
                        "description": "Optional filter by your effective share role."
                    },
                    "include_frozen": {
                        "type": "boolean",
                        "default": true,
                        "description": "Include frozen shares (default true)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 50
                    }
                }
            }),
        },
        ToolDef {
            name: GET_ORG_POLICIES,
            description: "Read-only summary of the active organization's sharing, local-host, vault lease, and Org Cloud policies and rollout features.",
            input_schema: json!({
                "type": "object",
                "properties": {}
            }),
        },
    ]
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListSharedChatsArgs {
    filter: Option<String>,
    role: Option<String>,
    include_frozen: Option<bool>,
    limit: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShareFilter {
    All,
    SharedWithMe,
    OrgWide,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrgPoliciesReply {
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    state: SubscriptionState,
    #[serde(default)]
    policies: OrgPolicies,
    #[serde(default)]
    features: Option<OrgFeatures>,
}

fn plain(error: RpcError) -> String {
    match error {
        RpcError::Failed(message) => message,
        RpcError::PermissionDenied(message) => format!("permission denied: {message}"),
        RpcError::UnknownMethod(_) => {
            "This Cielon doesn't support org multiplayer inspection yet; update Cielon to use it."
                .into()
        }
        other => other.to_string(),
    }
}

fn parse_filter(raw: Option<&str>) -> Result<ShareFilter, String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("all") => Ok(ShareFilter::All),
        Some("shared_with_me") => Ok(ShareFilter::SharedWithMe),
        Some("org_wide") => Ok(ShareFilter::OrgWide),
        Some(other) => Err(format!(
            "unknown filter {other:?}; expected \"all\", \"shared_with_me\", or \"org_wide\""
        )),
    }
}

fn parse_role(raw: Option<&str>) -> Result<Option<ShareRole>, String> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some("owner") => Ok(Some(ShareRole::Owner)),
        Some("driver") => Ok(Some(ShareRole::Driver)),
        Some("viewer") => Ok(Some(ShareRole::Viewer)),
        Some(other) => Err(format!(
            "unknown role {other:?}; expected \"owner\", \"driver\", or \"viewer\""
        )),
    }
}

impl Tools {
    pub(super) async fn multiplayer(&self, tool: &str, args: Value) -> Result<Value, String> {
        let normalized = if args.is_null() { json!({}) } else { args };
        match tool {
            LIST_SHARED_CHATS => {
                let parsed: ListSharedChatsArgs =
                    serde_json::from_value(normalized).map_err(|e| format!("invalid arguments: {e}"))?;
                self.list_shared_chats(parsed).await
            }
            GET_ORG_POLICIES => {
                if !normalized.is_object() {
                    return Err("invalid arguments: expected an object".into());
                }
                self.get_org_policies().await
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }

    async fn list_shared_chats(&self, args: ListSharedChatsArgs) -> Result<Value, String> {
        if self.zeron.origin().side_chats_only {
            return Err("shared sessions are outside a side-chat agent's scope".into());
        }
        let filter = parse_filter(args.filter.as_deref())?;
        let role = parse_role(args.role.as_deref())?;
        let include_frozen = args.include_frozen.unwrap_or(true);
        let limit = args.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

        // The Engine scopes this snapshot to the authenticated agent turn,
        // including delegated children. Never accept an actor from tool inputs.
        let feed = self.zeron.shared_chats_feed().await.map_err(plain)?;
        let chats: Vec<ShareSummary> = feed
            .shares
            .into_iter()
            .filter(|share| feed.org_id.as_ref().is_none_or(|org| *org == share.org_id))
            .filter(|share| share.role != ShareRole::Unknown)
            .filter(|share| match filter {
                ShareFilter::All => true,
                ShareFilter::SharedWithMe => {
                    share.org_role == OrgShareRole::None && share.role != ShareRole::Owner
                }
                ShareFilter::OrgWide => share.org_role != OrgShareRole::None,
            })
            .filter(|share| role.is_none_or(|expected| share.role == expected))
            .filter(|share| include_frozen || !share.frozen)
            .take(limit)
            .collect();

        let mut out = json!({
            "orgId": feed.org_id,
            "state": feed.state,
            "count": chats.len(),
            "chats": chats,
        });
        if let Some(error) = feed.error {
            out["error"] = json!(error);
        }
        Ok(out)
    }

    async fn get_org_policies(&self) -> Result<Value, String> {
        let raw = self.zeron.org_policies().await.map_err(plain)?;
        let reply: OrgPoliciesReply = serde_json::from_value(raw)
            .map_err(|e| format!("GetOrgPolicies: unexpected shape: {e}"))?;
        let features = reply.features.unwrap_or_default();
        Ok(json!({
            "orgId": reply.org_id,
            "state": reply.state,
            "policies": {
                "allowWholeOrgShare": reply.policies.allow_whole_org_share,
                "allowLocalHostDrivers": reply.policies.allow_local_host_drivers,
                "allowLocalVaultLeases": reply.policies.allow_local_vault_leases,
                "defaultLocalApprovalOwnerOnly": reply.policies.default_local_approval_owner_only,
                "orgCloudEnabled": reply.policies.org_cloud_enabled,
                "orgCloudMemberMonthlyCreditCap": reply.policies.org_cloud_member_monthly_credit_cap,
            },
            "features": features,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::catalog;
    use crate::cielon::{Origin, Zeron};
    use async_trait::async_trait;
    use futures::StreamExt;
    use std::sync::Arc;
    use cielon_proto::{SessionHostKind, ShareMember};
    use cielon_rpc::{RpcReply, RpcService, memory_client, methods};

    struct FakeMultiplayerEngine {
        shares: Vec<ShareSummary>,
        policies_payload: Value,
        org_id: Option<String>,
        feed_state: SubscriptionState,
    }

    impl Default for FakeMultiplayerEngine {
        fn default() -> Self {
            let s_owner = ShareSummary {
                chat_id: "chat-owner-1".into(),
                root_chat_id: "chat-owner-1".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-me".into(),
                host_device_id: "dev-local".into(),
                host_kind: SessionHostKind::Local,
                space_id: Some("sp-1".into()),
                repo_id: None,
                github_repo: Some("acme/zeron".into()),
                branch: Some("main".into()),
                title: "My Owned Share".into(),
                org_role: OrgShareRole::None,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                archived: false,
                acl_version: 1,
                updated_at: 400,
                role: ShareRole::Owner,
                members: Vec::new(),
                supports_control_grants: false,
                owner_driven_reason: None,
            };
            let s_direct_driver = ShareSummary {
                chat_id: "chat-driver-2".into(),
                root_chat_id: "chat-driver-2".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-alice".into(),
                host_device_id: "org-cloud-1".into(),
                host_kind: SessionHostKind::OrgCloud,
                space_id: None,
                repo_id: None,
                github_repo: Some("acme/api".into()),
                branch: Some("feat/auth".into()),
                title: "Auth Pairing".into(),
                org_role: OrgShareRole::None,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                archived: false,
                acl_version: 2,
                updated_at: 300,
                role: ShareRole::Driver,
                members: vec![ShareMember {
                    user_id: "u-me".into(),
                    role: ShareRole::Driver,
                    invited_by: "u-alice".into(),
                    created_at: 100,
                }],
                supports_control_grants: false,
                owner_driven_reason: None,
            };
            let s_org_viewer = ShareSummary {
                chat_id: "chat-org-3".into(),
                root_chat_id: "chat-org-3".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-bob".into(),
                host_device_id: "dev-bob".into(),
                host_kind: SessionHostKind::Local,
                space_id: None,
                repo_id: None,
                github_repo: None,
                branch: None,
                title: "Org Incident Review".into(),
                org_role: OrgShareRole::Viewer,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                archived: false,
                acl_version: 3,
                updated_at: 200,
                role: ShareRole::Viewer,
                members: Vec::new(),
                supports_control_grants: false,
                owner_driven_reason: None,
            };
            let s_frozen_org_driver = ShareSummary {
                chat_id: "chat-frozen-4".into(),
                root_chat_id: "chat-frozen-4".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-carol".into(),
                host_device_id: "org-cloud-2".into(),
                host_kind: SessionHostKind::OrgCloud,
                space_id: None,
                repo_id: None,
                github_repo: None,
                branch: None,
                title: "Frozen Org Session".into(),
                org_role: OrgShareRole::Driver,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: true,
                archived: false,
                acl_version: 4,
                updated_at: 100,
                role: ShareRole::Driver,
                members: Vec::new(),
                supports_control_grants: false,
                owner_driven_reason: None,
            };

            Self {
                shares: vec![s_owner, s_direct_driver, s_org_viewer, s_frozen_org_driver],
                policies_payload: json!({
                    "orgId": "org-1",
                    "state": "ready",
                    "policies": {
                        "allowWholeOrgShare": true,
                        "allowLocalHostDrivers": false,
                        "allowLocalVaultLeases": false,
                        "defaultLocalApprovalOwnerOnly": true,
                        "orgCloudEnabled": true,
                        "orgCloudMemberMonthlyCreditCap": 5000,
                        "secretSigningKey": "should-never-leak"
                    },
                    "features": {
                        "multiplayer": true,
                        "driving": false,
                        "orgCloud": true,
                        "orgCatalog": true
                    }
                }),
                org_id: Some("org-1".into()),
                feed_state: SubscriptionState::Ready,
            }
        }
    }

    #[async_trait]
    impl RpcService for FakeMultiplayerEngine {
        async fn handle(&self, method: &str, _params: Value) -> Result<RpcReply, RpcError> {
            match method {
                methods::WATCH_SHARED_CHATS => {
                    let payload = json!({
                        "state": self.feed_state,
                        "orgId": self.org_id,
                        "shares": self.shares,
                    });
                    Ok(RpcReply::Stream(
                        futures::stream::iter([payload]).chain(futures::stream::pending()).boxed(),
                    ))
                }
                methods::GET_ORG_POLICIES => RpcReply::value(&self.policies_payload),
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    fn tools_with(engine: Arc<FakeMultiplayerEngine>, origin: Origin) -> Tools {
        Tools::new(Arc::new(Zeron::with_client(memory_client(engine), origin)))
    }

    #[test]
    fn catalog_contains_only_read_only_multiplayer_tools_and_zero_mutations() {
        let defs = catalog();
        let names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        for required in NAMES {
            assert!(names.contains(&required), "missing {required}");
        }
        assert!(
            !names.contains(&"read_team_notes"),
            "read_team_notes must be removed from MCP catalog"
        );
        let forbidden_fragments = [
            "read_team_notes",
            "team_notes",
            "post_comment",
            "edit_comment",
            "delete_comment",
            "post_note",
            "edit_note",
            "delete_note",
            "write_note",
            "update_share",
            "delete_share",
            "add_share_member",
            "remove_share_member",
            "chat_share",
            "set_presence",
            "chat_presence",
            "fork_chat",
            "set_org_polic",
            "update_org_polic",
        ];
        for name in &names {
            for frag in forbidden_fragments {
                assert!(
                    !name.contains(frag),
                    "unexpected mutation/write/team-notes multiplayer tool {name:?} in catalog"
                );
            }
        }
    }

    #[tokio::test]
    async fn read_team_notes_is_absent_from_catalog_and_fails_if_invoked() {
        let engine = Arc::new(FakeMultiplayerEngine::default());
        let tools = tools_with(engine, Origin::default());
        let names: Vec<&str> = crate::tools::catalog().into_iter().map(|d| d.name).collect();
        assert!(!names.contains(&"read_team_notes"));
        assert!(!NAMES.contains(&"read_team_notes"));

        let err = tools
            .call("read_team_notes", json!({ "chat": "chat-driver-2" }))
            .await
            .unwrap_err();
        assert!(err.contains("unknown tool"), "unexpected err: {err}");
    }

    #[tokio::test]
    async fn list_shared_chats_never_expands_the_actor_snapshot() {
        let mut engine = FakeMultiplayerEngine::default();
        engine.shares.retain(|s| s.chat_id == "chat-driver-2");
        let mut unrelated = engine.shares[0].clone();
        unrelated.chat_id = "other-org".into();
        unrelated.org_id = "org-2".into();
        engine.shares.insert(0, unrelated);
        let mut unknown = engine.shares[1].clone();
        unknown.chat_id = "unknown-role".into();
        unknown.role = ShareRole::Unknown;
        engine.shares.insert(0, unknown);
        let tools = tools_with(
            Arc::new(engine),
            Origin {
                chat_id: Some("delegated-child".into()),
                ..Default::default()
            },
        );
        let view = tools
            .call(
                LIST_SHARED_CHATS,
                json!({
                    "limit": 1, "userId": "u-owner", "chatId": "chat-owner-1"
                }),
            )
            .await
            .unwrap();
        assert_eq!(view["count"], 1);
        assert_eq!(view["chats"][0]["chatId"], "chat-driver-2");
        let owners = tools
            .call(LIST_SHARED_CHATS, json!({"role":"owner"}))
            .await
            .unwrap();
        assert_eq!(owners["count"], 0);
    }

    #[tokio::test]
    async fn list_shared_chats_filters_by_audience_role_frozen_and_limit() {
        let engine = Arc::new(FakeMultiplayerEngine::default());
        let tools = tools_with(engine, Origin::default());

        let all = tools.call(LIST_SHARED_CHATS, json!({})).await.unwrap();
        assert_eq!(all["orgId"], "org-1");
        assert_eq!(all["state"], "ready");
        assert_eq!(all["count"], 4);

        let shared_with_me = tools
            .call(LIST_SHARED_CHATS, json!({ "filter": "shared_with_me" }))
            .await
            .unwrap();
        assert_eq!(shared_with_me["count"], 1);
        assert_eq!(shared_with_me["chats"][0]["chatId"], "chat-driver-2");
        assert_eq!(shared_with_me["chats"][0]["role"], "driver");
        assert_eq!(shared_with_me["chats"][0]["hostKind"], "org_cloud");

        let org_wide = tools
            .call(LIST_SHARED_CHATS, json!({ "filter": "org_wide" }))
            .await
            .unwrap();
        assert_eq!(org_wide["count"], 2);

        let org_wide_active = tools
            .call(
                LIST_SHARED_CHATS,
                json!({ "filter": "org_wide", "include_frozen": false }),
            )
            .await
            .unwrap();
        assert_eq!(org_wide_active["count"], 1);
        assert_eq!(org_wide_active["chats"][0]["chatId"], "chat-org-3");

        let drivers = tools
            .call(
                LIST_SHARED_CHATS,
                json!({ "role": "driver", "include_frozen": true, "limit": 1 }),
            )
            .await
            .unwrap();
        assert_eq!(drivers["count"], 1);
        assert_eq!(drivers["chats"][0]["chatId"], "chat-driver-2");

        assert!(
            tools
                .call(LIST_SHARED_CHATS, json!({ "filter": "private" }))
                .await
                .is_err()
        );
        assert!(
            tools
                .call(LIST_SHARED_CHATS, json!({ "role": "admin" }))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn side_chats_only_refuses_list_shared_chats() {
        let engine = Arc::new(FakeMultiplayerEngine::default());
        let side_tools = tools_with(
            engine,
            Origin {
                chat_id: Some("chat-owner-1".into()),
                side_chats_only: true,
                ..Default::default()
            },
        );

        let err = side_tools
            .call(LIST_SHARED_CHATS, json!({}))
            .await
            .unwrap_err();
        assert!(err.contains("side-chat"), "{err}");
    }

    #[tokio::test]
    async fn get_org_policies_returns_expected_fields_without_secrets() {
        let engine = Arc::new(FakeMultiplayerEngine::default());
        let tools = tools_with(engine, Origin::default());
        let res = tools.call(GET_ORG_POLICIES, json!({})).await.unwrap();
        assert_eq!(res["orgId"], "org-1");
        assert_eq!(res["state"], "ready");
        assert_eq!(
            res["policies"],
            json!({
                "allowWholeOrgShare": true,
                "allowLocalHostDrivers": false,
                "allowLocalVaultLeases": false,
                "defaultLocalApprovalOwnerOnly": true,
                "orgCloudEnabled": true,
                "orgCloudMemberMonthlyCreditCap": 5000,
            })
        );
        assert_eq!(
            res["features"],
            json!({
                "multiplayer": true,
                "driving": false,
                "orgCloud": true,
                "orgCatalog": true,
            })
        );
        assert!(res["policies"].get("secretSigningKey").is_none());

        // Older engines omitting `features` default all rollout flags to true.
        let mut legacy_engine = FakeMultiplayerEngine::default();
        legacy_engine.policies_payload = json!({
            "orgId": "org-legacy",
            "state": "ready",
            "policies": {
                "allowWholeOrgShare": true
            }
        });
        let legacy_tools = tools_with(Arc::new(legacy_engine), Origin::default());
        let legacy_res = legacy_tools.call(GET_ORG_POLICIES, json!({})).await.unwrap();
        assert_eq!(
            legacy_res["features"],
            json!({
                "multiplayer": true,
                "driving": true,
                "orgCloud": true,
                "orgCatalog": true,
            })
        );
    }
}
