use serde::{Deserialize, Serialize};

pub mod capabilities {
    pub const COMPOSER_REFERENCES_V1: &str = "composer-references-v1";
    pub const MESSAGE_QUEUE_V1: &str = "message-queue-v1";
    pub const MESSAGE_QUEUE_ACTIONS_V1: &str = "message-queue-actions-v1";
    pub const MESSAGE_QUEUE_ATTACHMENTS_V1: &str = "message-queue-attachments-v1";
    pub const MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1: &str =
        "message-queue-clean-attachment-text-v1";
    pub const MESSAGE_QUEUE_EDIT_LEASE_V1: &str = "message-queue-edit-lease-v1";
    pub const HARNESS_UPDATES_V1: &str = "harness-updates-v1";
    pub const PROJECTLESS_SCRATCH_V1: &str = "projectless-scratch-v1";
    pub const SIDEBAR_SECTION_ORDER_V1: &str = "sidebar-section-order-v1";
    pub const DESKTOP_NOTIFICATIONS_V1: &str = "desktop-notifications-v1";
    pub const PROVIDER_SWITCH_V1: &str = "provider-switch-v1";
    pub const BACKGROUND_TASKS_V1: &str = "background-tasks-v1";
    pub const ZGX_INTERFACE_V1: &str = "zgx-interface-v1";
    pub const UPDATE_ABILITY_V1: &str = "update-ability-v1";
    pub const ATTACHMENT_STORE_V1: &str = "attachment-store-v1";

    pub const ASYNC_DELEGATION_V1: &str = "async-delegation-v1";
    pub const NAVIGATOR_V1: &str = "navigator-v1";
    pub const MULTIPLAYER_V1: &str = "multiplayer-v1";
    pub const SESSION_COMMENTS_V1: &str = "session-comments-v1";
    pub const SESSION_FORK_V1: &str = "session-fork-v1";
    pub const ORG_CLOUD_V1: &str = "org-cloud-v1";
    pub const ORG_CATALOG_V1: &str = "org-catalog-v1";

    pub const CURRENT: &[&str] = &[
        COMPOSER_REFERENCES_V1,
        MESSAGE_QUEUE_V1,
        MESSAGE_QUEUE_ACTIONS_V1,
        MESSAGE_QUEUE_ATTACHMENTS_V1,
        MESSAGE_QUEUE_CLEAN_ATTACHMENT_TEXT_V1,
        MESSAGE_QUEUE_EDIT_LEASE_V1,
        HARNESS_UPDATES_V1,
        PROJECTLESS_SCRATCH_V1,
        SIDEBAR_SECTION_ORDER_V1,
        PROVIDER_SWITCH_V1,
        BACKGROUND_TASKS_V1,
        ZGX_INTERFACE_V1,
        UPDATE_ABILITY_V1,
        ATTACHMENT_STORE_V1,
        ASYNC_DELEGATION_V1,
        NAVIGATOR_V1,
        MULTIPLAYER_V1,
        SESSION_COMMENTS_V1,
        SESSION_FORK_V1,
        ORG_CLOUD_V1,
        ORG_CATALOG_V1,
        crate::voice::remote::CAPABILITY,
    ];

    pub fn current() -> Vec<String> {
        CURRENT.iter().map(|value| (*value).to_string()).collect()
    }
}

pub const KEEP_CHATS_LOCAL_FILE: &str = "keep-chats-local";
pub const DISABLE_ERROR_REPORTING_FILE: &str = "disable-error-reporting";

pub fn keeps_chats_local(data_dir: &std::path::Path) -> bool {
    data_dir.join(KEEP_CHATS_LOCAL_FILE).exists()
}

pub fn set_keep_chats_local(data_dir: &std::path::Path, on: bool) -> std::io::Result<()> {
    let marker = data_dir.join(KEEP_CHATS_LOCAL_FILE);
    if on {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(marker, b"")
    } else {
        match std::fs::remove_file(marker) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

pub fn error_reporting_disabled_by_env() -> bool {
    let raw = std::env::var("CIELON_DISABLE_ERROR_REPORTING")
        .ok()
        .or_else(|| std::env::var("ZERON_DISABLE_ERROR_REPORTING").ok());
    matches!(
        raw.as_deref().map(str::trim),
        Some("1" | "true" | "TRUE" | "yes" | "YES")
    )
}

pub fn error_reporting_preference(data_dir: &std::path::Path) -> bool {
    !data_dir.join(DISABLE_ERROR_REPORTING_FILE).exists()
}

pub fn error_reporting_enabled(data_dir: &std::path::Path) -> bool {
    !error_reporting_disabled_by_env() && error_reporting_preference(data_dir)
}

pub fn set_error_reporting_enabled(data_dir: &std::path::Path, on: bool) -> std::io::Result<()> {
    let marker = data_dir.join(DISABLE_ERROR_REPORTING_FILE);
    if on {
        match std::fs::remove_file(marker) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    } else {
        std::fs::create_dir_all(data_dir)?;
        std::fs::write(marker, b"")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceScope {
    Local,
    Synced,
    Development,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub device_id: String,
    pub workspace_scope: WorkspaceScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_sdk_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

impl EngineInfo {
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|value| value == capability)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgSigningKey {
    pub key: String,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub added_by: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgCatalogKind {
    Plugin,
    Template,
    Theme,
    Mcp,
}

impl OrgCatalogKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Template => "template",
            Self::Theme => "theme",
            Self::Mcp => "mcp",
        }
    }
}

impl std::fmt::Display for OrgCatalogKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogItem {
    pub kind: OrgCatalogKind,
    pub id: String,
    pub version: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub sha256: String,
    #[serde(default)]
    pub r2_key: String,
    pub signing_key: String,
    #[serde(default)]
    pub signer_fingerprint: String,
    #[serde(default)]
    pub signer_label: String,
    #[serde(default)]
    pub signer_revoked: bool,
    #[serde(default)]
    pub org_verified: bool,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub auto_load_cloud: bool,
    #[serde(default)]
    pub published_by: String,
    #[serde(default)]
    pub published_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogInstallResult {
    pub kind: OrgCatalogKind,
    pub id: String,
    pub version: String,
    pub requires_consent: bool,
    pub status: String,
    pub org_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_scope_uses_wire_safe_names() {
        for (scope, encoded) in [
            (WorkspaceScope::Local, "\"local\""),
            (WorkspaceScope::Synced, "\"synced\""),
            (WorkspaceScope::Development, "\"development\""),
        ] {
            assert_eq!(serde_json::to_string(&scope).unwrap(), encoded);
            assert_eq!(
                serde_json::from_str::<WorkspaceScope>(encoded).unwrap(),
                scope
            );
        }
    }

    #[test]
    fn engine_info_uses_camel_case_fields() {
        let info = EngineInfo {
            device_id: "device-1".into(),
            workspace_scope: WorkspaceScope::Local,
            cursor_sdk_version: Some("1.0.31".into()),
            capabilities: capabilities::current(),
            build: None,
        };
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            serde_json::json!({
                "deviceId": "device-1",
                "workspaceScope": "local",
                "cursorSdkVersion": "1.0.31",
                "capabilities": [
                    "composer-references-v1",
                    "message-queue-v1",
                    "message-queue-actions-v1",
                    "message-queue-attachments-v1",
                    "message-queue-clean-attachment-text-v1",
                    "message-queue-edit-lease-v1",
                    "harness-updates-v1",
                    "projectless-scratch-v1",
                    "sidebar-section-order-v1",
                    "provider-switch-v1",
                    "background-tasks-v1",
                    "zgx-interface-v1",
                    "update-ability-v1",
                    "attachment-store-v1",
                    "async-delegation-v1",
                    "navigator-v1",
                    "multiplayer-v1",
                    "session-comments-v1",
                    "session-fork-v1",
                    "org-cloud-v1",
                    "org-catalog-v1",
                    "voice-client-media-v1"
                ],
            })
        );
    }

    #[test]
    fn org_catalog_types_round_trip_with_wire_casing() {
        let key = OrgSigningKey {
            key: "abc".into(),
            fingerprint: "fp-1".into(),
            label: "Alice Mac".into(),
            added_by: "u1".into(),
            created_at: 100,
            revoked_at: None,
            revoked_by: None,
        };
        let key_json = serde_json::to_value(&key).unwrap();
        assert_eq!(key_json["addedBy"], "u1");
        assert_eq!(key_json["createdAt"], 100);
        assert!(key_json.get("revokedAt").is_none());
        assert_eq!(serde_json::from_value::<OrgSigningKey>(key_json).unwrap(), key);

        let item = OrgCatalogItem {
            kind: OrgCatalogKind::Mcp,
            id: "context7".into(),
            version: "1.0.0".into(),
            name: "Context7".into(),
            description: "Docs".into(),
            sha256: "deadbeef".into(),
            r2_key: "org-catalog/o1/mcp/context7/1.0.0".into(),
            signing_key: "abc".into(),
            signer_fingerprint: "fp-1".into(),
            signer_label: "Alice Mac".into(),
            signer_revoked: false,
            org_verified: true,
            signature: "sig".into(),
            recommended: true,
            auto_load_cloud: true,
            published_by: "u1".into(),
            published_at: 200,
        };
        let item_json = serde_json::to_value(&item).unwrap();
        assert_eq!(item_json["kind"], "mcp");
        assert_eq!(item_json["autoLoadCloud"], true);
        assert_eq!(item_json["orgVerified"], true);
        assert_eq!(serde_json::from_value::<OrgCatalogItem>(item_json).unwrap(), item);

        let result = OrgCatalogInstallResult {
            kind: OrgCatalogKind::Plugin,
            id: "my-plugin".into(),
            version: "1.0.0".into(),
            requires_consent: true,
            status: "pending".into(),
            org_verified: true,
            pending: None,
            request_id: None,
            theme_id: None,
        };
        let res_json = serde_json::to_value(&result).unwrap();
        assert_eq!(res_json["requiresConsent"], true);
        assert!(res_json.get("pending").is_none());
        assert_eq!(
            serde_json::from_value::<OrgCatalogInstallResult>(res_json).unwrap(),
            result
        );
    }

    #[test]
    fn old_engine_info_defaults_to_no_capabilities() {
        let info: EngineInfo = serde_json::from_value(serde_json::json!({
            "deviceId": "old",
            "workspaceScope": "synced"
        }))
        .unwrap();
        assert!(info.capabilities.is_empty());
        assert!(info.cursor_sdk_version.is_none());
        assert!(!info.supports(capabilities::MESSAGE_QUEUE_V1));
        assert!(!info.supports(capabilities::COMPOSER_REFERENCES_V1));
    }

    #[test]
    fn error_reporting_preference_persists_with_marker_file() {
        let dir = std::env::temp_dir().join(format!(
            "zeron-proto-err-pref-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(error_reporting_preference(&dir));
        set_error_reporting_enabled(&dir, false).unwrap();
        assert!(!error_reporting_preference(&dir));
        assert!(dir.join(DISABLE_ERROR_REPORTING_FILE).exists());
        set_error_reporting_enabled(&dir, true).unwrap();
        assert!(error_reporting_preference(&dir));
        assert!(!dir.join(DISABLE_ERROR_REPORTING_FILE).exists());
        set_error_reporting_enabled(&dir, true).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
