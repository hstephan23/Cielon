use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use base64::Engine as _;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use cielon_doc::{
    CommandBasedOn, CommandDisposition, DocError, EvaluationContext,
    MessagePart, MessageRole, MessageStatus, QueueDeliveryGate, QueuedMessage, SessionCommandEntry,
    SessionCommandPayload, SessionCommandStatus, SessionDoc, SessionMessageEntry, SubagentStatus,
    evaluate_command,
};
use cielon_proto::{ConversationSourceContext, HarnessId, UserInputAnswer, UserInputQuestion};
use cielon_sync::DocsStore;

use crate::chat2_checkpoint::{CheckpointPost, chat2_checkpoint_parts, post_chat2_checkpoint};
use crate::http_error::describe_http_error;
use crate::project_actions::{
    ProjectActionSetupHandoff, ProjectActionsStore, launch_project_setup_action,
};
use crate::sessions::{SessionsEngine, SteerOutcome};
use crate::workspace_host::WorkspaceHost;
use crate::{EngineError, Terminals, new_id, now_ms};

const SNAPSHOT_DEBOUNCE_MS: u64 = 1_000;
const ROOM_CHECKPOINT_LIMIT: usize = 256 * 1024 * 1024;

fn checkpoint_fits(bytes: usize) -> bool {
    bytes <= ROOM_CHECKPOINT_LIMIT
}

pub const QUEUE_EDIT_LEASE_MS: i64 = 60_000;

const WAKE_BOOT_MARGIN_MS: i64 = 60 * 60 * 1000;

const WARM_DOC_CAP: usize = 12;

const LONG_TRANSCRIPT_BYTES: usize = 1 << 20;

const RESIDENT_BYTES_PER_SNAPSHOT_BYTE: usize = 6;

const DOC_RESIDENT_FLOOR_BYTES: usize = 512 * 1024;

const SYNC_IDLE_MS: i64 = 10_000;
const SYNC_QUANTUM_MS: i64 = 30_000;
const ACTIVE_SYNC_CAP: usize = 28;
const SYNC_ADMISSION_BATCH: usize = 4;
const SYNC_PASS_SPACING: std::time::Duration = std::time::Duration::from_millis(100);
const SYNC_CATCH_UP_QUANTUM_MS: i64 = 300_000;
const REOPEN_REFRESH_SPACING_MS: i64 = 15_000;
const REOPEN_REFRESH_DEADLINE_MS: i64 = 20_000;
const QUIESCE_LEASE: std::time::Duration = std::time::Duration::from_secs(180);

pub(crate) const ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION: &str = "provider_tos_owner_only: antigravity_consumer_oauth. Google Antigravity Terms of Service do not allow sharing an individual Antigravity account across users. Use Team Notes or Fork & Propose onto your own machine, or configure GEMINI_API_KEY / enterprise auth for shared driving.";
pub(crate) const CODEX_SHARED_DRIVER_TOS_REJECTION: &str = "provider_tos_owner_only: codex_consumer_oauth. OpenAI Terms of Use do not allow sharing an individual ChatGPT/Codex account across users. Use Team Notes or Fork & Propose onto your own machine, or configure OPENAI_API_KEY / Org Cloud for shared driving.";
pub(crate) const CLAUDE_SHARED_DRIVER_TOS_REJECTION: &str = "provider_tos_owner_only: claude_consumer_oauth. Anthropic Consumer Terms do not allow sharing an individual Claude account across users. Use Team Notes or Fork & Propose onto your own machine, or configure ANTHROPIC_API_KEY / enterprise auth / Org Cloud for shared driving.";

pub(crate) const OWNER_DRIVEN_REASON_ANTIGRAVITY_CONSUMER_OAUTH: &str =
    "antigravity_consumer_oauth";
pub(crate) const OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH: &str = "codex_consumer_oauth";
pub(crate) const OWNER_DRIVEN_REASON_CLAUDE_CONSUMER_OAUTH: &str = "claude_consumer_oauth";
pub(crate) const OWNER_DRIVEN_REASON_UNVERIFIED: &str = "unverified_provider_auth";
pub(crate) const UNVERIFIED_SHARED_DRIVER_TOS_REJECTION: &str = "provider_tos_owner_only: unverified_provider_auth. Only the owner can drive this chat because the provider authentication could not be verified for sharing.";
// Consumed by the account environment before the request reaches the harness.
pub(crate) const VAULT_ONLY_ENV: &str = "CIELON_INTERNAL_ORG_VAULT_ONLY";
pub(crate) const SHARED_DRIVER_ENV: &str = "CIELON_INTERNAL_SHARED_DRIVER";
const SHARED_ANCESTOR_MAX_DEPTH: usize = 16;

pub(crate) fn provider_shared_driver_tos_rejection(harness: HarnessId) -> &'static str {
    match harness {
        HarnessId::Antigravity => ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION,
        HarnessId::Codex => CODEX_SHARED_DRIVER_TOS_REJECTION,
        HarnessId::ClaudeCode => CLAUDE_SHARED_DRIVER_TOS_REJECTION,
        _ => UNVERIFIED_SHARED_DRIVER_TOS_REJECTION,
    }
}

pub(crate) fn provider_owner_driven_reason(harness: HarnessId) -> &'static str {
    match harness {
        HarnessId::Antigravity => OWNER_DRIVEN_REASON_ANTIGRAVITY_CONSUMER_OAUTH,
        HarnessId::Codex => OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH,
        HarnessId::ClaudeCode => OWNER_DRIVEN_REASON_CLAUDE_CONSUMER_OAUTH,
        _ => OWNER_DRIVEN_REASON_UNVERIFIED,
    }
}

fn read_antigravity_settings_auth_method(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let method = value
        .pointer("/auth/type")
        .or_else(|| value.pointer("/security/auth/selectedType"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(match method {
        "vertex-ai" => "agent-platform".to_owned(),
        other => other.to_owned(),
    })
}

fn saved_antigravity_auth_method(home: &Path) -> Option<String> {
    read_antigravity_settings_auth_method(&home.join("antigravity-cli").join("settings.json"))
        .or_else(|| cielon_harness::acp::antigravity_saved_auth_method(home))
        .or_else(|| {
            read_antigravity_settings_auth_method(
                &home.join("antigravity-acp").join("settings.json"),
            )
        })
}

fn is_non_consumer_antigravity_auth_method(method: &str) -> bool {
    matches!(
        method.trim(),
        "gemini-api-key" | "agent-platform" | "vertex-ai"
    )
}

fn env_has_non_empty(
    request: Option<&cielon_proto::RunRequest>,
    env_var: &impl Fn(&str) -> Option<String>,
    key: &str,
) -> bool {
    request
        .and_then(|r| r.env.get(key))
        .is_some_and(|v| !v.trim().is_empty())
        || env_var(key).is_some_and(|v| !v.trim().is_empty())
}

fn env_is_truthy(
    request: Option<&cielon_proto::RunRequest>,
    env_var: &impl Fn(&str) -> Option<String>,
    key: &str,
) -> bool {
    let truthy = |v: &str| {
        let trimmed = v.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    };
    request
        .and_then(|r| r.env.get(key))
        .is_some_and(|v| truthy(v))
        || env_var(key).is_some_and(|v| truthy(&v))
}

fn antigravity_uses_non_consumer_auth_with_env(
    host_kind: cielon_proto::SessionHostKind,
    request: Option<&cielon_proto::RunRequest>,
    home: Option<&Path>,
    env_var: impl Fn(&str) -> Option<String>,
) -> bool {
    if host_kind == cielon_proto::SessionHostKind::OrgCloud {
        return true;
    }
    if let Some(method) = home.and_then(saved_antigravity_auth_method) {
        return is_non_consumer_antigravity_auth_method(&method);
    }
    env_has_non_empty(request, &env_var, "GEMINI_API_KEY")
}

/// Returns `true` when an Antigravity session is configured with non-consumer
/// authentication (`GEMINI_API_KEY`, enterprise `agent-platform` / `vertex-ai`,
/// or Org Cloud) rather than an individual consumer Google OAuth subscription.
pub(crate) fn antigravity_uses_non_consumer_auth(
    host_kind: cielon_proto::SessionHostKind,
    request: Option<&cielon_proto::RunRequest>,
    home: Option<&Path>,
) -> bool {
    antigravity_uses_non_consumer_auth_with_env(host_kind, request, home, |key| {
        std::env::var(key).ok()
    })
}

fn read_codex_auth_json_has_api_key(path: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    value
        .get("OPENAI_API_KEY")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

fn resolved_codex_home(
    request: Option<&cielon_proto::RunRequest>,
    user_home: Option<&Path>,
    env_var: &impl Fn(&str) -> Option<String>,
) -> Option<std::path::PathBuf> {
    if let Some(dir) = request
        .and_then(|r| r.env.get("CODEX_HOME"))
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
    {
        return Some(std::path::PathBuf::from(dir));
    }
    if let Some(dir) = env_var("CODEX_HOME")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
    {
        return Some(std::path::PathBuf::from(dir));
    }
    user_home.map(|home| home.join(".codex"))
}

fn codex_uses_non_consumer_auth_with_env(
    host_kind: cielon_proto::SessionHostKind,
    request: Option<&cielon_proto::RunRequest>,
    user_home: Option<&Path>,
    env_var: impl Fn(&str) -> Option<String>,
) -> bool {
    if host_kind == cielon_proto::SessionHostKind::OrgCloud {
        return true;
    }
    if env_has_non_empty(request, &env_var, "OPENAI_API_KEY")
        || env_has_non_empty(request, &env_var, "CODEX_API_KEY")
    {
        return true;
    }
    resolved_codex_home(request, user_home, &env_var)
        .is_some_and(|dir| read_codex_auth_json_has_api_key(&dir.join("auth.json")))
}

/// Returns `true` when a Codex session is configured with non-consumer
/// authentication (`OPENAI_API_KEY`, `CODEX_API_KEY`, API-key `auth.json`,
/// or Org Cloud) rather than an individual consumer ChatGPT OAuth subscription.
pub(crate) fn codex_uses_non_consumer_auth(
    host_kind: cielon_proto::SessionHostKind,
    request: Option<&cielon_proto::RunRequest>,
    user_home: Option<&Path>,
) -> bool {
    codex_uses_non_consumer_auth_with_env(host_kind, request, user_home, |key| {
        std::env::var(key).ok()
    })
}

fn claude_uses_non_consumer_auth_with_env(
    host_kind: cielon_proto::SessionHostKind,
    request: Option<&cielon_proto::RunRequest>,
    env_var: impl Fn(&str) -> Option<String>,
) -> bool {
    if host_kind == cielon_proto::SessionHostKind::OrgCloud {
        return true;
    }
    if env_has_non_empty(request, &env_var, "CLAUDE_CODE_OAUTH_TOKEN") {
        return false;
    }
    env_has_non_empty(request, &env_var, "ANTHROPIC_API_KEY")
        || env_has_non_empty(request, &env_var, "ANTHROPIC_AUTH_TOKEN")
        || env_is_truthy(request, &env_var, "CLAUDE_CODE_USE_BEDROCK")
        || env_is_truthy(request, &env_var, "CLAUDE_CODE_USE_VERTEX")
        || env_is_truthy(request, &env_var, "CLAUDE_CODE_USE_FOUNDRY")
}

/// Returns `true` when a Claude Code session is configured with non-consumer
/// authentication (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, Bedrock, Vertex,
/// Foundry, or Org Cloud) rather than an individual consumer Claude OAuth subscription.
pub(crate) fn claude_uses_non_consumer_auth(
    host_kind: cielon_proto::SessionHostKind,
    request: Option<&cielon_proto::RunRequest>,
) -> bool {
    claude_uses_non_consumer_auth_with_env(host_kind, request, |key| std::env::var(key).ok())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DelegatedOrigin {
    pub(crate) user_id: String,
    pub(crate) share_chat_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TurnAuthorRecord {
    user_id: String,
    origin_chat_id: Option<String>,
}

#[cfg(test)]
#[derive(Clone, Default)]
struct ProviderAuthTestOverride {
    antigravity_home: Option<std::path::PathBuf>,
    user_home: Option<std::path::PathBuf>,
    env: std::collections::BTreeMap<String, String>,
}

#[cfg(test)]
static SYNC_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncAdmission {
    Join,
    Seed,
}

const TRANSFER_CHUNK_B64: usize = 60_000;
const TRANSFER_CHUNK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const TRANSFER_COMMIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const TRANSFER_BACKOFF_BASE: std::time::Duration = std::time::Duration::from_secs(2);
const TRANSFER_BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(30);
const ATTACHMENT_WAIT_MAX: std::time::Duration = std::time::Duration::from_secs(15 * 60);
const ATTACHMENT_WAIT_MAX_MS: i64 = ATTACHMENT_WAIT_MAX.as_millis() as i64;
const ATTACHMENT_WAIT_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

enum TransferError {
    Transient(String),
    Permanent(String),
}

const ROWS_GRACE: std::time::Duration = std::time::Duration::from_secs(10);
const ROWS_POLL: std::time::Duration = std::time::Duration::from_secs(1);
const RELAY_BACKOFF_BASE: std::time::Duration = std::time::Duration::from_secs(5);
const RELAY_BACKOFF_CAP: std::time::Duration = std::time::Duration::from_secs(30);
const RELAY_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const RELAY_GIVE_UP: std::time::Duration = std::time::Duration::from_secs(15 * 60);
const RELAY_MIN_VERSION: (u64, u64, u64) = (0, 2, 12);

#[derive(Clone)]
pub struct EdgeConfig {
    pub url: String,
    pub token: Arc<dyn cielon_rpc::TokenSource>,
    pub device_id: String,
    pub org_id: Option<String>,
}

impl std::fmt::Debug for EdgeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EdgeConfig")
            .field("url", &self.url)
            .field("token", &"<provider>")
            .finish()
    }
}

impl EdgeConfig {
    pub fn new(url: impl Into<String>, token: Arc<dyn cielon_rpc::TokenSource>) -> Self {
        Self {
            url: url.into(),
            token,
            device_id: String::new(),
            org_id: None,
        }
    }

    pub fn with_device(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = device_id.into();
        self
    }

    pub fn with_org(mut self, org_id: Option<String>) -> Self {
        self.org_id = org_id
            .map(|org| org.trim().to_string())
            .filter(|org| !org.is_empty());
        self
    }

    pub fn with_static_token(url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::new(url, Arc::new(cielon_rpc::StaticToken(token.into())))
    }

    pub async fn bearer(&self) -> Result<String, cielon_rpc::TokenError> {
        self.token.token().await
    }

    pub fn token_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.token.subscribe()
    }

    pub fn room_url(&self, path: impl Into<String>) -> Arc<dyn cielon_sync::UrlProvider> {
        self.room_url_with_host(path, None)
    }

    fn room_url_with_host(
        &self,
        path: impl Into<String>,
        host_device: Option<String>,
    ) -> Arc<dyn cielon_sync::UrlProvider> {
        let ws_base = self.url.replacen("http", "ws", 1);
        Arc::new(EdgeRoomUrl {
            base: format!("{}{}", ws_base.trim_end_matches('/'), path.into()),
            token: self.token.clone(),
            device_id: self.device_id.clone(),
            host_device,
        })
    }
}

struct EdgeRoomUrl {
    base: String,
    token: Arc<dyn cielon_rpc::TokenSource>,
    device_id: String,
    host_device: Option<String>,
}

impl cielon_sync::UrlProvider for EdgeRoomUrl {
    fn url(&self) -> futures::future::BoxFuture<'static, Result<String, cielon_sync::SyncError>> {
        let token = self.token.clone();
        let base = self.base.clone();
        let device = self.device_id.clone();
        let host = self.host_device.clone();
        Box::pin(async move {
            let token = token.token().await.map_err(cielon_sync::SyncError::from)?;
            let mut url = format!("{base}?token={token}");
            if !device.is_empty() {
                url.push_str(&format!("&device={device}"));
            }
            if let Some(chat_id) = base
                .split('/')
                .skip_while(|seg| *seg != "chat2")
                .nth(1)
                .filter(|seg| !seg.is_empty())
            {
                let mut parsed = reqwest::Url::parse(&url)
                    .map_err(|e| cielon_sync::SyncError::Protocol(e.to_string()))?;
                parsed.query_pairs_mut().append_pair("chatId", chat_id);
                url = parsed.into();
            }
            if let Some(host) = host {
                let mut parsed = reqwest::Url::parse(&url)
                    .map_err(|e| cielon_sync::SyncError::Protocol(e.to_string()))?;
                parsed.query_pairs_mut().append_pair("hostDevice", &host);
                url = parsed.into();
            }
            Ok(url)
        })
    }
}

mod relay;
pub use relay::relay_layer_enabled;

#[derive(Debug, Clone)]
pub struct DocHostConfig {
    pub device_id: String,
    pub default_harness: HarnessId,
    pub edge: Option<EdgeConfig>,
}

const MAX_TOOL_SIDECAR_BYTES: usize = 1024 * 1024;

struct QueuedSidecarUpload {
    url: String,
    part_id: String,
    content_type: String,
    rev: u64,
    body: Vec<u8>,
    durable: bool,
    is_tombstone: bool,
}

fn sidecar_tombstone_body(part_id: &str, content_type: &str) -> Vec<u8> {
    if part_id.contains("--sub--") {
        let entry = cielon_doc::SessionMessageEntry {
            id: "redacted".into(),
            role: cielon_doc::MessageRole::Assistant,
            parts: vec![cielon_doc::MessagePart::Text {
                id: "t0".into(),
                text: "[Transcript withheld: exceeded sidecar size limit]".into(),
            }],
            created_at: 0,
            device_id: String::new(),
            status: Some(cielon_doc::MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            author_user_id: None,
            author_name: None,
            human_only: false,
        };
        serde_json::to_vec(&vec![entry])
            .unwrap_or_else(|_| b"[]".to_vec())
    } else if part_id.ends_with(".diff") || content_type.starts_with("application/json") {
        b"{}".to_vec()
    } else {
        b"[Output withheld: exceeded sidecar size limit]".to_vec()
    }
}

fn bound_sidecar_body(
    part_id: &str,
    content_type: &str,
    body: Vec<u8>,
    durable: bool,
) -> Option<(Vec<u8>, bool)> {
    if body.len() <= MAX_TOOL_SIDECAR_BYTES {
        return Some((body, false));
    }
    if durable {
        tracing::warn!(
            part_id,
            bytes = body.len(),
            limit = MAX_TOOL_SIDECAR_BYTES,
            "durable sidecar upload exceeded size limit; publishing bounded redacted tombstone"
        );
        Some((sidecar_tombstone_body(part_id, content_type), true))
    } else {
        tracing::warn!(
            part_id,
            bytes = body.len(),
            limit = MAX_TOOL_SIDECAR_BYTES,
            "routine sidecar upload exceeded size limit; skipping"
        );
        None
    }
}

struct SidecarUploadSlot {
    running: bool,
    pending: Option<QueuedSidecarUpload>,
    wake: Arc<tokio::sync::Notify>,
}

impl Default for SidecarUploadSlot {
    fn default() -> Self {
        Self {
            running: false,
            pending: None,
            wake: Arc::new(tokio::sync::Notify::new()),
        }
    }
}

struct DocHostInner {
    store: Arc<DocsStore>,
    config: DocHostConfig,
    sessions: Mutex<Option<SessionsEngine>>,
    quiesced: AtomicBool,
    boot_recovery_finished: AtomicBool,
    quiesce_generation: AtomicU64,
    #[cfg(test)]
    wake_checks: AtomicUsize,
    dispatching: Arc<AtomicUsize>,
    workspace: OnceLock<WorkspaceHost>,
    org_sync: Mutex<Option<crate::org_sync::OrgSync>>,
    chat2_read_only: Mutex<HashSet<String>>,
    repos: OnceLock<crate::repos::Repos>,
    project_action_runtime: OnceLock<(ProjectActionsStore, Terminals)>,
    shutdown: CancellationToken,
    edge_disconnected: AtomicBool,
    sync_kick: Arc<tokio::sync::Notify>,
    remote_wake_kick: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    scheduler_passes: AtomicUsize,
    #[cfg(test)]
    remote_wake_scans: AtomicUsize,
    #[cfg(test)]
    provider_auth_test_override: Mutex<Option<ProviderAuthTestOverride>>,
    provider_accounts: OnceLock<crate::AgentAccounts>,
    provider_broker: OnceLock<crate::credentials::CredentialBroker>,
    last_turn_author: Mutex<HashMap<String, TurnAuthorRecord>>,
    delegated_command_origins: Mutex<HashMap<String, DelegatedOrigin>>,
    delegated_message_origins: Mutex<HashMap<(String, String), DelegatedOrigin>>,
    tasks: TaskTracker,
    handles: Mutex<HashMap<String, Arc<ChatDocHandle>>>,
    document_loads: AtomicU64,
    focus_clock: AtomicU64,
    opening: Mutex<()>,
    seeding: Mutex<HashSet<String>>,
    seed_waiting: Mutex<HashSet<String>>,
    drain_waiting: Mutex<HashSet<String>>,
    sidecar_queue: Mutex<HashMap<String, SidecarUploadSlot>>,
    uploads: OnceLock<crate::uploads::Uploads>,
    connectivity: OnceLock<watch::Sender<cielon_proto::Connectivity>>,
    connectivity_started: AtomicBool,
    workspace_wired: tokio::sync::Notify,
    transfers: watch::Sender<Vec<cielon_proto::TransferProgress>>,
    connectivity_grace: Mutex<DegradeGrace>,
    executing: Mutex<HashSet<String>>,
    links: OnceLock<Arc<cielon_rpc::LinkCache>>,
    http: reqwest::Client,
    held_active: Mutex<HashSet<String>>,
    held_gate: Mutex<()>,
    held_kick: tokio::sync::Notify,
    held_status: watch::Sender<Vec<cielon_proto::HeldSendStatus>>,
    store_looks: Mutex<HashMap<String, attachment_store::StoreLook>>,
}

fn canonicalize_with_missing_tail(path: &Path) -> std::path::PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    if let Some((ancestor, canonical)) = path
        .ancestors()
        .find_map(|dir| dir.canonicalize().ok().map(|p| (dir, p)))
        && let Ok(remaining) = path.strip_prefix(ancestor)
    {
        return if remaining.as_os_str().is_empty() {
            canonical
        } else {
            canonical.join(remaining)
        };
    }
    path.to_path_buf()
}

/// If `cwd` equals `old_root` or lies inside a subdirectory of `old_root`
/// (matching either literally or after canonicalizing existing path prefixes),
/// returns `new_root` with any relative subdirectory preserved.
pub(crate) fn rebase_worktree_cwd(cwd: &str, old_root: &Path, new_root: &Path) -> Option<String> {
    let cwd_path = Path::new(cwd);
    if let Ok(rel) = cwd_path.strip_prefix(old_root) {
        let target = if rel.as_os_str().is_empty() {
            new_root.to_path_buf()
        } else {
            new_root.join(rel)
        };
        return Some(target.to_string_lossy().into_owned());
    }
    let canonical_old = canonicalize_with_missing_tail(old_root);
    let canonical_cwd = canonicalize_with_missing_tail(cwd_path);
    if let Ok(rel) = canonical_cwd.strip_prefix(&canonical_old) {
        let target = if rel.as_os_str().is_empty() {
            new_root.to_path_buf()
        } else {
            new_root.join(rel)
        };
        return Some(target.to_string_lossy().into_owned());
    }
    None
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn command_transfers(entry: &SessionCommandEntry) -> Vec<crate::uploads::AttachmentTransfer> {
    let refs: Vec<String> = match &entry.payload {
        SessionCommandPayload::Run { request, .. } => request
            .attachments
            .iter()
            .filter(|p| crate::uploads::is_pending_ref(p))
            .cloned()
            .collect(),
        SessionCommandPayload::Steer { prompt, .. }
        | SessionCommandPayload::PostMessage { text: prompt, .. } => {
            crate::uploads::pending_refs_in(prompt)
        }
        _ => Vec::new(),
    };
    refs.iter()
        .filter_map(|r| crate::uploads::parse_pending_ref(r))
        .map(
            |(upload_id, file_name)| crate::uploads::AttachmentTransfer {
                upload_id: upload_id.to_string(),
                file_name: file_name.to_string(),
            },
        )
        .collect()
}

struct TransferProgressGuard<'a> {
    host: &'a DocHost,
    upload_id: &'a str,
}

impl Drop for TransferProgressGuard<'_> {
    fn drop(&mut self) {
        self.host.transfer_progress_clear(self.upload_id);
    }
}

const DEGRADE_GRACE: std::time::Duration = std::time::Duration::from_secs(4);

const CONNECTIVITY_STEADY: std::time::Duration = std::time::Duration::from_secs(5);
const CONNECTIVITY_SETTLE_TICKS: u32 = 3;

fn connectivity_healthy(posture: &cielon_proto::Connectivity) -> bool {
    use cielon_proto::ConnectivityState as S;
    matches!(posture.state, S::Connected | S::Disabled) && posture.chats.iter().all(|chat| chat.connected)
}

enum GraceKey<'a> {
    OsPath,
    Registry,
    Chat(&'a str),
}

#[derive(Default)]
struct DegradeGrace {
    os_path: Option<std::time::Instant>,
    registry: Option<std::time::Instant>,
    chats: HashMap<String, std::time::Instant>,
}

impl DegradeGrace {
    fn degraded(&mut self, key: GraceKey, raw: bool, now: std::time::Instant) -> bool {
        let slot: &mut Option<std::time::Instant> = match key {
            GraceKey::OsPath => &mut self.os_path,
            GraceKey::Registry => &mut self.registry,
            GraceKey::Chat(id) => {
                if raw && !self.chats.contains_key(id) {
                    self.chats.insert(id.to_string(), now);
                }
                match self.chats.get_mut(id) {
                    Some(_) if !raw => {
                        self.chats.remove(id);
                        return false;
                    }
                    Some(since) => return now.duration_since(*since) >= DEGRADE_GRACE,
                    None => return false,
                }
            }
        };
        if !raw {
            *slot = None;
            return false;
        }
        let since = *slot.get_or_insert(now);
        now.duration_since(since) >= DEGRADE_GRACE
    }

    fn timing(&self) -> bool {
        self.os_path.is_some() || self.registry.is_some() || !self.chats.is_empty()
    }

    fn retain_chats(&mut self, keep: impl Fn(&str) -> bool) {
        self.chats.retain(|id, _| keep(id));
    }
}

struct ChatConnectionSnapshot {
    sync_started: bool,
    sync_requested: bool,
    stats: Option<cielon_sync::ChatStatsSnapshot>,
    delivery_live: bool,
}

impl ChatConnectionSnapshot {
    fn read(handle: &ChatDocHandle) -> Self {
        let sync_started = handle.sync_started.load(Ordering::Acquire);
        let sync_requested = handle.sync_requested.load(Ordering::Acquire);
        let client = lock(&handle.chat2);
        Self {
            sync_started,
            sync_requested,
            stats: client.as_ref().map(|client| client.stats()),
            delivery_live: sync_started
                && client.as_ref().is_some_and(|client| client.delivery_live()),
        }
    }

    fn sync_expected(&self) -> bool {
        self.sync_started || self.sync_requested
    }
}

#[derive(Clone)]
pub struct DocHost {
    inner: Arc<DocHostInner>,
}

#[derive(Clone)]
pub(crate) struct WeakDocHost(Weak<DocHostInner>);

impl WeakDocHost {
    pub(crate) fn upgrade(&self) -> Option<DocHost> {
        self.0.upgrade().map(|inner| DocHost { inner })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueSend {
    NextTurn,
    Steer,
    Interrupt,
}

const ATTACHMENT_ONLY_PROMPT: &str = "See the attached image(s).";
const ATTACHMENT_PROMPT_HEADER: &str = "Attached images (local files — open them to view):";

fn queued_message_prompt(text: &str, attachments: &[String]) -> String {
    if attachments.is_empty() {
        return text.to_string();
    }
    let refs = attachments
        .iter()
        .map(|path| format!("- {path}"))
        .collect::<Vec<_>>()
        .join("\n");
    let trailer = format!("\n\n{ATTACHMENT_PROMPT_HEADER}\n{refs}");
    let body = text.strip_suffix(&trailer).unwrap_or(text);
    let body = if body.trim().is_empty() {
        ATTACHMENT_ONLY_PROMPT
    } else {
        body
    };
    format!("{body}{trailer}")
}

fn queued_row_text(text: &str, has_files: bool) -> &str {
    if has_files && text.trim().is_empty() {
        ATTACHMENT_ONLY_PROMPT
    } else {
        text
    }
}

fn queue_text_hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BeginQueueEditOutcome {
    Acquired {
        lease_id: String,
        text: String,
        attachments: Vec<String>,
        base_text_hash: String,
        expires_at_ms: i64,
    },
    Locked {
        owner_device_id: String,
        expires_at_ms: i64,
    },
    Missing,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RenewQueueEditOutcome {
    Renewed { expires_at_ms: i64 },
    Lost,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishQueueEditAction {
    Commit,
    Cancel,
    Discard,
    ReleaseUnchanged,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FinishQueueEditOutcome {
    Committed,
    Cancelled,
    Discarded,
    Released,
    Conflict { current_text: String },
    Lost,
    Missing,
}

#[derive(Clone, Default)]
pub struct TranscriptSnapshot {
    pub entries: Arc<Vec<Arc<SessionMessageEntry>>>,
    pub replay_baseline: Arc<cielon_doc::TranscriptBaseline>,
}

pub struct ChatDocHandle {
    chat_id: String,
    device_id: String,
    doc: Arc<SessionDoc>,
    sync_kick: Arc<tokio::sync::Notify>,
    unwatch_waiter: Arc<AtomicBool>,
    unwatch_cancel: CancellationToken,
    runtime: Option<tokio::runtime::Handle>,
    messages_tx: watch::Sender<TranscriptSnapshot>,
    transcript_import: Mutex<()>,
    transcript_history: Arc<Mutex<crate::transcript_history::TranscriptHistory>>,
    queue_tx: watch::Sender<Vec<QueuedMessage>>,
    changes: watch::Receiver<u64>,
    drain_lock: tokio::sync::Mutex<()>,
    command_drain_lock: tokio::sync::Mutex<()>,
    steered_rows: Mutex<Vec<String>>,
    held_sends: Mutex<HashMap<String, cielon_proto::RunRequest>>,
    stopped_by: Mutex<Option<String>>,
    queue_paused: AtomicBool,
    queue_frozen_by_recovery: AtomicBool,
    mirror_dirty: AtomicBool,
    last_access: AtomicI64,
    last_focus: AtomicU64,
    sync_focus_served: AtomicU64,
    snapshot_bytes: AtomicUsize,
    room_gen: u32,
    checkpointing: Arc<AtomicBool>,
    retired: AtomicBool,
    chat2: Mutex<Option<cielon_sync::ChatClient>>,
    chat2_attached: Arc<tokio::sync::Notify>,
    desired_presence: Mutex<Option<(cielon_proto::PresenceState, Option<cielon_proto::PresenceViewport>, Option<bool>)>>,
    sync_started: AtomicBool,
    sync_requested: AtomicBool,
    sync_background: AtomicBool,
    sync_last_started: AtomicI64,
    sync_wait_since: AtomicI64,
    sync_service_until: AtomicI64,
    sync_wake_version: AtomicI64,
    sync_wake_ticket: AtomicU64,
    wake_durable_mark: AtomicU64,
    sync_cancel: Mutex<CancellationToken>,
    writers: Arc<AtomicUsize>,
    pub(crate) persistence: Option<Arc<crate::chat_persistence::ChatPersistence>>,
    chat2_pending_local: Mutex<Vec<PendingLocalUpdate>>,
    relay_import_publish: Mutex<RelayImportPublishState>,
    publication_failed: AtomicBool,
    checkpoint_barrier: AtomicBool,
    checkpoint_barrier_lock: Mutex<()>,
    barrier_wake: Arc<tokio::sync::Notify>,
    checkpoint_too_large_vv: Mutex<Option<loro::VersionVector>>,
    chat2_local_sub: Mutex<Option<loro::Subscription>>,
    relay: Mutex<Option<Arc<relay::ChatRelayState>>>,
    reopen: Mutex<ReopenRefresh>,
    sync_caught_up_logged: AtomicBool,
    command_authors: Mutex<HashMap<String, cielon_proto::CommandAuthor>>,
    queued_authors: Mutex<HashMap<String, (Option<String>, Option<String>)>>,
    _sub: loro::Subscription,
}

#[derive(Default)]
struct RelayImportPublishState {
    in_flight: usize,
    deferred: Vec<crate::chat2_host::CappedExport>,
}

pub(crate) struct RelayImportPublishGuard {
    handle: Arc<ChatDocHandle>,
    store: Arc<DocsStore>,
}

impl Drop for RelayImportPublishGuard {
    fn drop(&mut self) {
        loop {
            let batch = {
                let mut state = lock(&self.handle.relay_import_publish);
                if state.in_flight == 1 && !state.deferred.is_empty() {
                    std::mem::take(&mut state.deferred)
                } else {
                    state.in_flight = state.in_flight.saturating_sub(1);
                    return;
                }
            };
            for exported in batch {
                self.handle.publish_local_export(&self.store, exported);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingLocalKind {
    Local,
    Republish,
    Checkpoint,
}

#[derive(Clone)]
struct PendingLocalUpdate {
    batch_id: String,
    bytes: Vec<u8>,
    kind: PendingLocalKind,
}

#[derive(Default)]
struct ReopenRefresh {
    opened: i64,
    asked_at: i64,
    pending: Option<PendingRefresh>,
}

#[derive(Clone, Copy)]
struct PendingRefresh {
    catch_up: u64,
    host: Option<u64>,
    since: i64,
}

struct ResetFlag(Arc<AtomicBool>);
impl Drop for ResetFlag {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

struct DispatchGuard(Arc<AtomicUsize>);
impl Drop for DispatchGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ExecutingGuard<'a> {
    executing: &'a Mutex<HashSet<String>>,
    id: String,
}

impl<'a> ExecutingGuard<'a> {
    fn acquire(executing: &'a Mutex<HashSet<String>>, id: String) -> Option<Self> {
        if lock(executing).insert(id.clone()) {
            Some(Self { executing, id })
        } else {
            None
        }
    }
}

impl Drop for ExecutingGuard<'_> {
    fn drop(&mut self) {
        lock(self.executing).remove(&self.id);
    }
}

pub struct DocWriter {
    doc: Arc<SessionDoc>,
    writers: Arc<AtomicUsize>,
    sync_kick: Arc<tokio::sync::Notify>,
}
impl std::ops::Deref for DocWriter {
    type Target = SessionDoc;
    fn deref(&self) -> &Self::Target {
        &self.doc
    }
}
impl Drop for DocWriter {
    fn drop(&mut self) {
        if self.writers.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.sync_kick.notify_one();
        }
    }
}
impl Drop for DocHostInner {
    fn drop(&mut self) {
        self.sync_kick.notify_one();
        self.remote_wake_kick.notify_one();
    }
}

async fn changed<T>(rx: &mut Option<watch::Receiver<T>>) -> Option<Result<(), watch::error::RecvError>> {
    match rx {
        Some(rx) => Some(rx.changed().await),
        None => std::future::pending().await,
    }
}

impl Drop for ChatDocHandle {
    fn drop(&mut self) {
        lock(&self.sync_cancel).cancel();
        self.unwatch_cancel.cancel();
    }
}

pub(crate) fn latest_switch(
    entries: &[impl std::borrow::Borrow<SessionMessageEntry>],
) -> Option<Option<HarnessId>> {
    for entry in entries.iter().rev().map(std::borrow::Borrow::borrow) {
        for part in &entry.parts {
            match part {
                MessagePart::Switch { to_harness, .. } => {
                    return Some(to_harness.as_deref().and_then(HarnessId::from_slug));
                }
                MessagePart::Fork { .. } => return None,
                _ => {}
            }
        }
    }
    None
}

impl ChatDocHandle {
    pub(crate) fn uploadable_updates(&self, pending: Vec<(String, Vec<u8>)>) -> Vec<(String, Vec<u8>)> {
        match &*lock(&self.relay) {
            Some(state) => state.uploadable(pending),
            None => pending,
        }
    }

    pub(crate) fn republishes_imports(&self) -> bool {
        lock(&self.relay).as_ref().is_some_and(|state| state.republishes_queue_rows())
    }

    pub fn is_relay_host(&self) -> bool {
        lock(&self.relay).as_ref().is_some_and(|state| state.is_hosting())
    }

    pub fn chat2_presence_snapshot(&self) -> Vec<cielon_proto::PresenceMember> {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::presence_snapshot)
            .unwrap_or_default()
    }

    pub fn chat2_connection_state(&self) -> (cielon_proto::SubscriptionState, Option<String>) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.connection_state()
        } else {
            (cielon_proto::SubscriptionState::Loading, None)
        }
    }

    pub fn chat2_send_presence_state(&self, state: cielon_proto::PresenceState) {
        self.chat2_send_presence_update(state, None, None);
    }

    pub fn chat2_send_presence_update(
        &self,
        state: cielon_proto::PresenceState,
        viewport: Option<Option<cielon_proto::PresenceViewport>>,
        pointer: Option<Option<cielon_proto::PresencePointer>>,
    ) {
        self.chat2_send_presence_update_with_door(state, viewport, pointer, None);
    }

    pub fn chat2_send_presence_update_with_door(
        &self,
        state: cielon_proto::PresenceState,
        viewport: Option<Option<cielon_proto::PresenceViewport>>,
        pointer: Option<Option<cielon_proto::PresencePointer>>,
        open_door: Option<bool>,
    ) {
        self.chat2_send_presence_update_full(state, viewport, pointer, open_door, None);
    }

    pub fn chat2_send_presence_update_full(
        &self,
        state: cielon_proto::PresenceState,
        viewport: Option<Option<cielon_proto::PresenceViewport>>,
        pointer: Option<Option<cielon_proto::PresencePointer>>,
        open_door: Option<bool>,
        typing_draft: Option<Option<String>>,
    ) {
        {
            let mut desired = lock(&self.desired_presence);
            if state == cielon_proto::PresenceState::Left {
                *desired = None;
            } else {
                let next_vp = match viewport.clone() {
                    Some(vp) => vp,
                    None => desired.as_ref().and_then(|(_, vp, _)| vp.clone()),
                };
                let next_door = match open_door {
                    Some(true) => Some(true),
                    Some(false) => None,
                    None => desired.as_ref().and_then(|(_, _, door)| *door),
                };
                *desired = Some((state, next_vp, next_door));
            }
        }
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.send_presence_update_full(state, viewport, pointer, open_door, typing_draft);
        }
    }

    pub fn chat2_comments_snapshot(&self) -> (u64, Vec<cielon_proto::SessionComment>) {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::comments_snapshot)
            .unwrap_or((0, Vec::new()))
    }

    pub fn chat2_comments_reconciled_seq(&self) -> u64 {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::comments_reconciled_seq)
            .unwrap_or(0)
    }

    pub fn chat2_merge_comments(&self, head_seq: u64, comments: Vec<cielon_proto::SessionComment>) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_comments(head_seq, comments);
        }
    }

    pub fn chat2_merge_reconciled_comments(
        &self,
        head_seq: u64,
        comments: Vec<cielon_proto::SessionComment>,
    ) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_reconciled_comments(head_seq, comments);
        }
    }

    pub fn is_chat2_caught_up(&self) -> bool {
        lock(&self.chat2).as_ref().is_some_and(|c| c.caught_up())
    }

    pub fn chat2_request_comments(&self, after_seq: u64) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            let _ = client.request_comments(after_seq);
        }
    }

    pub fn chat2_reactions_snapshot(&self) -> (u64, Vec<cielon_proto::MessageReaction>) {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::reactions_snapshot)
            .unwrap_or((0, Vec::new()))
    }

    pub fn chat2_reactions_reconciled_seq(&self) -> u64 {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::reactions_reconciled_seq)
            .unwrap_or(0)
    }

    pub fn chat2_merge_reactions(&self, head_seq: u64, reactions: Vec<cielon_proto::MessageReaction>) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_reactions(head_seq, reactions);
        }
    }

    pub fn chat2_merge_reconciled_reactions(
        &self,
        head_seq: u64,
        reactions: Vec<cielon_proto::MessageReaction>,
    ) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_reconciled_reactions(head_seq, reactions);
        }
    }

    pub fn chat2_request_reactions(&self, after_seq: u64) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            let _ = client.request_reactions(after_seq);
        }
    }

    pub fn chat2_room_head_seq(&self) -> u64 {
        lock(&self.chat2)
            .as_ref()
            .map_or(0, |client| {
                let stats = client.stats();
                stats.head_seq.max(stats.cursor)
            })
    }

    pub fn chat2_proposals_snapshot(&self) -> (u64, u64, Vec<cielon_proto::SessionProposal>) {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::proposals_snapshot)
            .unwrap_or((0, 0, Vec::new()))
    }

    pub fn chat2_proposals_reconciled_seq(&self) -> u64 {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::proposals_reconciled_seq)
            .unwrap_or(0)
    }

    pub fn chat2_merge_proposals(
        &self,
        head_seq: u64,
        current_room_head_seq: u64,
        proposals: Vec<cielon_proto::SessionProposal>,
    ) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_proposals(head_seq, current_room_head_seq, proposals);
        }
    }

    pub fn chat2_merge_reconciled_proposals(
        &self,
        head_seq: u64,
        current_room_head_seq: u64,
        proposals: Vec<cielon_proto::SessionProposal>,
    ) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_reconciled_proposals(head_seq, current_room_head_seq, proposals);
        }
    }

    pub fn chat2_control_grants_snapshot(
        &self,
    ) -> (u64, Option<bool>, Vec<cielon_proto::ControlGrant>) {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::control_grants_snapshot)
            .unwrap_or((0, None, Vec::new()))
    }

    pub fn chat2_control_grants_reconciled_seq(&self) -> u64 {
        lock(&self.chat2)
            .as_ref()
            .map(cielon_sync::ChatClient::control_grants_reconciled_seq)
            .unwrap_or(0)
    }

    pub fn chat2_control_grants_reconciled(&self) -> bool {
        lock(&self.chat2)
            .as_ref()
            .is_some_and(cielon_sync::ChatClient::control_grants_reconciled)
    }

    pub fn chat2_request_control_grants(&self, after_seq: u64) -> Result<(), cielon_sync::SyncError> {
        let guard = lock(&self.chat2);
        let Some(client) = guard.as_ref() else {
            return Err(cielon_sync::SyncError::Closed);
        };
        client.request_control_grants(after_seq)
    }

    pub fn chat2_merge_control_grants(
        &self,
        head_seq: u64,
        supports_control_grants: Option<bool>,
        grants: Vec<cielon_proto::ControlGrant>,
    ) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_control_grants(head_seq, supports_control_grants, grants);
        }
    }

    pub fn chat2_merge_reconciled_control_grants(
        &self,
        head_seq: u64,
        supports_control_grants: Option<bool>,
        grants: Vec<cielon_proto::ControlGrant>,
    ) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.merge_reconciled_control_grants(head_seq, supports_control_grants, grants);
        }
    }

    pub fn set_control_grant_writable(&self, writable: bool) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            client.set_control_grant_writable(writable);
        }
    }

    pub fn chat2_request_proposals(&self, after_seq: u64) {
        if let Some(client) = lock(&self.chat2).as_ref() {
            let _ = client.request_proposals(after_seq);
        }
    }

    pub fn subscribe_chat2_events(
        &self,
    ) -> Option<tokio::sync::broadcast::Receiver<cielon_sync::ChatEvent>> {
        lock(&self.chat2).as_ref().map(cielon_sync::ChatClient::events)
    }

    pub fn chat2_attached_notify(&self) -> Arc<tokio::sync::Notify> {
        self.chat2_attached.clone()
    }

    pub async fn wait_chat2_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<cielon_sync::ChatEvent> {
        loop {
            let notified = self.chat2_attached.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(rx) = self.subscribe_chat2_events() {
                return rx;
            }
            notified.await;
        }
    }

    pub(crate) fn has_checkpoint_barrier(&self) -> bool {
        self.checkpoint_barrier.load(Ordering::Acquire)
    }

    pub(crate) fn checkpoint_parked_for_size(&self) -> bool {
        let parked = lock(&self.checkpoint_too_large_vv);
        parked
            .as_ref()
            .is_some_and(|vv| *vv == self.doc.doc().oplog_vv())
    }

    pub(crate) fn park_checkpoint_too_large(&self, vv: loro::VersionVector) {
        let mut parked = lock(&self.checkpoint_too_large_vv);
        if self.doc.doc().oplog_vv() == vv {
            *parked = Some(vv);
        } else {
            *parked = None;
            drop(parked);
            if self.has_checkpoint_barrier() {
                self.barrier_wake.notify_one();
            }
        }
    }

    pub(crate) fn clear_checkpoint_too_large(&self) {
        *lock(&self.checkpoint_too_large_vv) = None;
    }

    pub(crate) fn wake_checkpoint_if_parked_for_size(&self) {
        if !self.has_checkpoint_barrier() {
            return;
        }
        let mut parked = lock(&self.checkpoint_too_large_vv);
        if parked
            .as_ref()
            .is_some_and(|vv| *vv != self.doc.doc().oplog_vv())
        {
            *parked = None;
            drop(parked);
            self.barrier_wake.notify_one();
        }
    }

    pub(crate) fn note_checkpoint_barrier(&self) {
        let _barrier = lock(&self.checkpoint_barrier_lock);
        self.checkpoint_barrier.store(true, Ordering::Release);
        self.barrier_wake.notify_one();
    }

    pub(crate) fn record_durable_rejection(
        &self,
        store: &DocsStore,
        batch_id: &str,
    ) -> Result<(), String> {
        let _barrier = lock(&self.checkpoint_barrier_lock);
        store
            .reject_chat_update(&self.chat_id, batch_id)
            .map_err(|e| e.to_string())?;
        self.checkpoint_barrier.store(true, Ordering::Release);
        self.barrier_wake.notify_one();
        Ok(())
    }

    pub(crate) fn park_undurable_updates(&self, updates: Vec<(String, Vec<u8>)>) {
        if updates.is_empty() {
            return;
        }
        let _barrier = lock(&self.checkpoint_barrier_lock);
        let mut pending = lock(&self.chat2_pending_local);
        let mut parked: Vec<PendingLocalUpdate> = updates
            .into_iter()
            .map(|(batch_id, bytes)| PendingLocalUpdate {
                batch_id,
                bytes,
                kind: PendingLocalKind::Local,
            })
            .collect();
        parked.append(&mut *pending);
        *pending = parked;
        self.publication_failed.store(true, Ordering::Release);
        self.checkpoint_barrier.store(true, Ordering::Release);
        drop(pending);
        self.sync_kick.notify_one();
        self.barrier_wake.notify_one();
    }

    fn select_uploadable_prefix_locked(
        &self,
        store: &DocsStore,
        _barrier: &std::sync::MutexGuard<'_, ()>,
    ) -> Result<(Vec<(String, Vec<u8>)>, bool), String> {
        let (updates, promoted_oversized) =
            crate::chat2_host::select_uploadable_prefix_in_store(store, &self.chat_id)?;
        let still_blocked = promoted_oversized
            || store
                .has_rejected_chat_updates(&self.chat_id)
                .unwrap_or(true)
            || lock(&self.chat2_pending_local)
                .iter()
                .any(|entry| entry.kind == PendingLocalKind::Checkpoint);
        self.checkpoint_barrier
            .store(still_blocked, Ordering::Release);
        if still_blocked {
            self.barrier_wake.notify_one();
        }
        Ok((updates, promoted_oversized))
    }

    pub(crate) fn select_uploadable_prefix(
        &self,
        store: &DocsStore,
    ) -> Result<(Vec<(String, Vec<u8>)>, bool), String> {
        let barrier = lock(&self.checkpoint_barrier_lock);
        self.select_uploadable_prefix_locked(store, &barrier)
    }

    pub(crate) fn release_checkpoint_barrier(&self, store: &DocsStore) {
        let client_guard = lock(&self.chat2);
        let relay_state = lock(&self.relay).clone();
        self.release_checkpoint_barrier_with_client(
            store,
            client_guard.as_ref(),
            relay_state.as_ref(),
        );
    }

    fn release_checkpoint_barrier_with_client(
        &self,
        store: &DocsStore,
        client: Option<&cielon_sync::ChatClient>,
        relay_state: Option<&Arc<relay::ChatRelayState>>,
    ) -> bool {
        loop {
            let epoch_before = client.map(|c| c.rejection_epoch());
            let (pending, promoted_oversized) = {
                let barrier = lock(&self.checkpoint_barrier_lock);
                match self.select_uploadable_prefix_locked(store, &barrier) {
                    Ok(result) => result,
                    Err(_) => return false,
                }
            };
            let Some(client) = client else {
                if promoted_oversized
                    && let Some(state) = relay_state
                {
                    state.publish_oversized_local(&[]);
                }
                return promoted_oversized;
            };
            let uploadable = match relay_state {
                Some(state) => state.uploadable(pending),
                None => pending,
            };
            match client.enqueue_replay_prefix(epoch_before.unwrap_or(0), uploadable) {
                cielon_sync::chat_client::EnqueueReplayResult::Enqueued
                | cielon_sync::chat_client::EnqueueReplayResult::Deferred => {
                    if promoted_oversized {
                        if let Some(state) = relay_state {
                            state.publish_oversized_local(&[]);
                        }
                        client.notify_checkpoint_needed();
                    }
                    return promoted_oversized;
                }
                cielon_sync::chat_client::EnqueueReplayResult::StaleEpoch => continue,
            }
        }
    }

    pub(crate) fn retire_covered_rejections(&self, store: &DocsStore, vv: &loro::VersionVector) {
        let mut retired = false;
        let mut kick_pending = false;
        {
            let _barrier = lock(&self.checkpoint_barrier_lock);
            let mut failed = lock(&self.chat2_pending_local);
            let mut idx = 0;
            while idx < failed.len() {
                let covered = failed[idx].kind == PendingLocalKind::Checkpoint
                    && loro::LoroDoc::decode_import_blob_meta(&failed[idx].bytes, true)
                        .ok()
                        .is_some_and(|meta| vv.includes_vv(&meta.partial_end_vv));
                if covered {
                    failed.remove(idx);
                    retired = true;
                } else {
                    idx += 1;
                }
            }
            if failed.is_empty() {
                self.publication_failed.store(false, Ordering::Release);
            } else if retired {
                kick_pending = true;
            }
            drop(failed);
            if let Ok(rejected) = store.rejected_chat_updates(&self.chat_id) {
                for (batch_id, bytes) in rejected {
                    let covered = loro::LoroDoc::decode_import_blob_meta(&bytes, true)
                        .ok()
                        .is_some_and(|meta| vv.includes_vv(&meta.partial_end_vv));
                    if covered && store.acknowledge_chat_update(&self.chat_id, &batch_id).is_ok() {
                        retired = true;
                    }
                }
            }
        }
        if kick_pending {
            self.sync_kick.notify_one();
        }
        if retired {
            self.release_checkpoint_barrier(store);
        }
    }

    pub(crate) fn retire_rejection_batch_ids(&self, store: &DocsStore, batch_ids: &[String]) {
        if batch_ids.is_empty() {
            return;
        }
        let mut retired_any = false;
        {
            let _barrier = lock(&self.checkpoint_barrier_lock);
            for batch_id in batch_ids {
                match store.acknowledge_chat_update(&self.chat_id, batch_id) {
                    Ok(()) => retired_any = true,
                    Err(err) => {
                        tracing::warn!(%err, "chat2: checkpoint obligation retirement failed; will retry");
                    }
                }
            }
        }
        if retired_any {
            self.release_checkpoint_barrier(store);
        }
    }

    pub(crate) fn republish_chunks(&self, store: &DocsStore, chunks: Vec<Vec<u8>>) {
        if chunks.is_empty() {
            return;
        }
        let client_guard = lock(&self.chat2);
        let Some(client) = &*client_guard else {
            return;
        };
        let relay_state = lock(&self.relay).clone();
        if self.publication_failed.load(Ordering::Acquire) {
            self.flush_pending_local_with_client(store, Some(client), relay_state.as_ref());
        }
        let batches: Vec<(String, Vec<u8>)> = chunks
            .into_iter()
            .map(|bytes| (uuid::Uuid::new_v4().to_string(), bytes))
            .collect();
        if self.publication_failed.load(Ordering::Acquire) {
            let mut pending = lock(&self.chat2_pending_local);
            for (batch_id, bytes) in batches {
                pending.push(PendingLocalUpdate {
                    batch_id,
                    bytes,
                    kind: PendingLocalKind::Republish,
                });
            }
            self.publication_failed.store(true, Ordering::Release);
            drop(pending);
            self.sync_kick.notify_one();
            return;
        }
        match store.enqueue_chat_updates(&self.chat_id, &batches) {
            Ok(()) => {
                let epoch_before = client.rejection_epoch();
                let blocked = {
                    let _barrier = lock(&self.checkpoint_barrier_lock);
                    self.checkpoint_barrier.load(Ordering::Acquire)
                };
                if !blocked
                    && client.enqueue_replay_prefix(epoch_before, batches)
                        == cielon_sync::chat_client::EnqueueReplayResult::StaleEpoch
                {
                    self.release_checkpoint_barrier_with_client(
                        store,
                        Some(client),
                        relay_state.as_ref(),
                    );
                }
            }
            Err(err) => {
                let mut pending = lock(&self.chat2_pending_local);
                for (batch_id, bytes) in batches {
                    pending.push(PendingLocalUpdate {
                        batch_id,
                        bytes,
                        kind: PendingLocalKind::Republish,
                    });
                }
                self.publication_failed.store(true, Ordering::Release);
                drop(pending);
                self.sync_kick.notify_one();
                tracing::error!(chat = %self.chat_id, %err, "chat2: durable outbox write failed");
            }
        }
    }

    pub(crate) fn flush_pending_local_with_client(
        &self,
        store: &DocsStore,
        client: Option<&cielon_sync::ChatClient>,
        relay_state: Option<&Arc<relay::ChatRelayState>>,
    ) {
        let persisted = {
            let _barrier = lock(&self.checkpoint_barrier_lock);
            let mut failed = lock(&self.chat2_pending_local);
            if failed.is_empty() {
                self.publication_failed.store(false, Ordering::Release);
                return;
            }
            let entries: Vec<(&str, &[u8], bool)> = failed
                .iter()
                .map(|entry| {
                    (
                        entry.batch_id.as_str(),
                        entry.bytes.as_slice(),
                        entry.kind == PendingLocalKind::Checkpoint,
                    )
                })
                .collect();
            if store
                .enqueue_chat_outbox_entries(&self.chat_id, &entries)
                .is_err()
            {
                return;
            }
            if failed
                .iter()
                .any(|entry| entry.kind == PendingLocalKind::Checkpoint)
            {
                self.checkpoint_barrier.store(true, Ordering::Release);
                self.barrier_wake.notify_one();
            }
            self.publication_failed.store(false, Ordering::Release);
            std::mem::take(&mut *failed)
        };
        let mut notify_checkpoint = false;
        let mut needs_replay = false;
        for entry in persisted {
            match entry.kind {
                PendingLocalKind::Checkpoint => {
                    if let Some(state) = relay_state {
                        state.publish_oversized_local(&entry.bytes);
                    }
                    notify_checkpoint = true;
                }
                PendingLocalKind::Local => {
                    if relay_state
                        .is_some_and(|state| state.publish_local(&entry.batch_id, &entry.bytes))
                    {
                        continue;
                    }
                    needs_replay = true;
                }
                PendingLocalKind::Republish => {
                    needs_replay = true;
                }
            }
        }
        if needs_replay && client.is_some() {
            self.release_checkpoint_barrier_with_client(store, client, relay_state);
        }
        if notify_checkpoint
            && let Some(client) = client
        {
            client.notify_checkpoint_needed();
        }
    }

    pub(crate) fn begin_relay_import_publish(
        self: &Arc<Self>,
        store: Arc<DocsStore>,
    ) -> RelayImportPublishGuard {
        lock(&self.relay_import_publish).in_flight += 1;
        RelayImportPublishGuard {
            handle: self.clone(),
            store,
        }
    }

    fn publish_local_export(
        &self,
        store: &DocsStore,
        exported: crate::chat2_host::CappedExport,
    ) {
        let client_guard = lock(&self.chat2);
        let relay_state = lock(&self.relay).clone();
        match exported {
            crate::chat2_host::CappedExport::Chunks(chunks) => {
                if self.publication_failed.load(Ordering::Acquire) {
                    self.flush_pending_local_with_client(
                        store,
                        client_guard.as_ref(),
                        relay_state.as_ref(),
                    );
                }
                let batches: Vec<(String, Vec<u8>)> = chunks
                    .into_iter()
                    .map(|bytes| (uuid::Uuid::new_v4().to_string(), bytes))
                    .collect();
                if self.publication_failed.load(Ordering::Acquire) {
                    let mut pending = lock(&self.chat2_pending_local);
                    for (batch_id, bytes) in batches {
                        pending.push(PendingLocalUpdate {
                            batch_id,
                            bytes,
                            kind: PendingLocalKind::Local,
                        });
                    }
                    self.publication_failed.store(true, Ordering::Release);
                    drop(pending);
                    self.sync_kick.notify_one();
                } else {
                    match store.enqueue_chat_updates(&self.chat_id, &batches) {
                        Ok(()) => {
                            let epoch_before = client_guard
                                .as_ref()
                                .map(|client| client.rejection_epoch());
                            let blocked = {
                                let _barrier = lock(&self.checkpoint_barrier_lock);
                                self.checkpoint_barrier.load(Ordering::Acquire)
                            };
                            let mut live_batches = Vec::new();
                            for (batch_id, bytes) in batches {
                                if relay_state.as_ref().is_some_and(|state| {
                                    state.publish_local(&batch_id, &bytes)
                                }) {
                                    continue;
                                }
                                if !blocked {
                                    live_batches.push((batch_id, bytes));
                                }
                            }
                            if !live_batches.is_empty()
                                && let Some(client) = &*client_guard
                                && client.enqueue_replay_prefix(
                                    epoch_before.unwrap_or(0),
                                    live_batches,
                                ) == cielon_sync::chat_client::EnqueueReplayResult::StaleEpoch
                            {
                                self.release_checkpoint_barrier_with_client(
                                    store,
                                    Some(client),
                                    relay_state.as_ref(),
                                );
                            }
                        }
                        Err(err) => {
                            let mut pending = lock(&self.chat2_pending_local);
                            for (batch_id, bytes) in batches {
                                pending.push(PendingLocalUpdate {
                                    batch_id,
                                    bytes,
                                    kind: PendingLocalKind::Local,
                                });
                            }
                            self.publication_failed.store(true, Ordering::Release);
                            drop(pending);
                            self.sync_kick.notify_one();
                            tracing::error!(chat = %self.chat_id, %err, "chat2: durable outbox write failed");
                        }
                    }
                }
            }
            crate::chat2_host::CappedExport::NeedsCheckpoint { blob } => {
                tracing::warn!(
                    chat = %self.chat_id,
                    bytes = blob.len(),
                    "chat2: indivisible local update exceeds row cap; routing to checkpoint recovery"
                );
                self.enqueue_checkpoint_obligation_with_client(
                    store,
                    &client_guard,
                    relay_state.as_ref(),
                    blob,
                );
            }
        }
    }

    pub(crate) fn enqueue_checkpoint_obligation(&self, store: &DocsStore, blob: Vec<u8>) {
        let client_guard = lock(&self.chat2);
        let relay_state = lock(&self.relay).clone();
        self.enqueue_checkpoint_obligation_with_client(
            store,
            &client_guard,
            relay_state.as_ref(),
            blob,
        );
    }

    pub(crate) fn enqueue_checkpoint_obligation_with_client(
        &self,
        store: &DocsStore,
        client_guard: &Option<cielon_sync::ChatClient>,
        relay_state: Option<&Arc<relay::ChatRelayState>>,
        blob: Vec<u8>,
    ) {
        if self.publication_failed.load(Ordering::Acquire) {
            self.flush_pending_local_with_client(store, client_guard.as_ref(), relay_state);
        }
        let batch_id = uuid::Uuid::new_v4().to_string();
        let (persisted, kick_sync) = {
            let _barrier = lock(&self.checkpoint_barrier_lock);
            self.checkpoint_barrier.store(true, Ordering::Release);
            self.barrier_wake.notify_one();
            let mut pending = lock(&self.chat2_pending_local);
            if !pending.is_empty() {
                pending.push(PendingLocalUpdate {
                    batch_id,
                    bytes: blob.clone(),
                    kind: PendingLocalKind::Checkpoint,
                });
                self.publication_failed.store(true, Ordering::Release);
                (false, true)
            } else {
                drop(pending);
                match store.enqueue_rejected_chat_update(&self.chat_id, &batch_id, &blob) {
                    Ok(()) => (true, false),
                    Err(err) => {
                        let mut pending = lock(&self.chat2_pending_local);
                        pending.push(PendingLocalUpdate {
                            batch_id,
                            bytes: blob.clone(),
                            kind: PendingLocalKind::Checkpoint,
                        });
                        self.publication_failed.store(true, Ordering::Release);
                        drop(pending);
                        tracing::error!(
                            chat = %self.chat_id,
                            %err,
                            "chat2: durable checkpoint obligation write failed"
                        );
                        (false, true)
                    }
                }
            }
        };
        if kick_sync {
            self.sync_kick.notify_one();
        }
        if persisted {
            if let Some(state) = relay_state {
                state.publish_oversized_local(&blob);
            }
            if let Some(client) = client_guard {
                client.notify_checkpoint_needed();
            }
        }
    }

    pub(crate) fn continues_with_sent_message(&self) -> bool {
        let in_flight = self.doc.read_commands().is_ok_and(|commands| {
            let pending: Vec<&str> = commands
                .iter()
                .filter(|c| c.status == SessionCommandStatus::Pending)
                .filter_map(|c| match &c.payload {
                    SessionCommandPayload::Run { message_id, .. } => Some(message_id.as_str()),
                    SessionCommandPayload::Steer { message_id, .. } => {
                        Some(message_id.as_deref().unwrap_or(c.id.as_str()))
                    }
                    _ => None,
                })
                .collect();
            !pending.is_empty()
                && self.doc.read_entries_shared().is_ok_and(|entries| {
                    pending
                        .iter()
                        .any(|id| !entries.iter().any(|e| e.id == *id))
                })
        });
        if in_flight {
            return true;
        }
        if self.queue_paused.load(Ordering::Acquire) {
            return false;
        }
        let Ok(Some(head)) = self.doc.read_queue().map(|q| q.into_iter().next()) else {
            return false;
        };
        head.delivery_gate.is_none()
            && (lock(&self.held_sends).contains_key(&head.id)
                || lock(&self.steered_rows).contains(&head.id))
    }

    fn sync_protected(&self) -> bool {
        self.messages_tx.receiver_count() > 0
            || self.queue_tx.receiver_count() > 0
            || self.writers.load(Ordering::Acquire) > 0
    }

    pub fn chat_id(&self) -> &str {
        &self.chat_id
    }

    pub(crate) fn commit_voice(
        &self,
        transcript: &cielon_proto::voice::VoiceTranscript,
    ) -> Result<Option<String>, EngineError> {
        let _owner = lock(&self.transcript_import);
        cielon_doc::voice::commit_voice_transcript(
            &self.doc,
            transcript,
            &self.device_id,
            chrono::Utc::now().timestamp_millis(),
        )
        .map_err(EngineError::from)
    }

    pub fn doc(&self) -> &SessionDoc {
        &self.doc
    }

    pub fn writer(&self) -> DocWriter {
        self.writers.fetch_add(1, Ordering::AcqRel);
        DocWriter {
            doc: self.doc.clone(),
            writers: self.writers.clone(),
            sync_kick: self.sync_kick.clone(),
        }
    }

    pub fn doc_arc(&self) -> Arc<SessionDoc> {
        self.doc.clone()
    }

    pub fn watch_messages(&self) -> watch::Receiver<TranscriptSnapshot> {
        self.touch();
        if let Some(chat2) = lock(&self.chat2).as_ref() {
            chat2.probe();
        }
        let _import = lock(&self.transcript_import);
        let rx = {
            if self.messages_tx.receiver_count() == 0 {
                *lock(&self.transcript_history) = Default::default();
            }
            self.messages_tx.subscribe()
        };
        self.note_viewer();
        self.doc.set_keep_read_cache(true);
        if self.mirror_dirty.load(Ordering::Acquire) {
            self.publish_messages_locked();
        }
        rx
    }

    pub fn watch_queue(&self) -> watch::Receiver<Vec<QueuedMessage>> {
        self.touch();
        let rx = self.queue_tx.subscribe();
        self.note_viewer();
        self.publish_queue();
        rx
    }

    fn note_viewer(&self) {
        let Some(runtime) = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.runtime.clone())
        else {
            return;
        };
        if self.unwatch_waiter.swap(true, Ordering::AcqRel) {
            return;
        }
        let (messages, queue) = (self.messages_tx.clone(), self.queue_tx.clone());
        let (waiter, kick) = (self.unwatch_waiter.clone(), self.sync_kick.clone());
        let gone = self.unwatch_cancel.clone();
        runtime.spawn(async move {
            loop {
                tokio::select! {
                    _ = gone.cancelled() => return,
                    _ = async { messages.closed().await; queue.closed().await } => {}
                }
                waiter.store(false, Ordering::Release);
                kick.notify_one();
                if (messages.receiver_count() > 0 || queue.receiver_count() > 0)
                    && !waiter.swap(true, Ordering::AcqRel)
                {
                    continue;
                }
                break;
            }
        });
    }

    fn steer_slot(&self, id: &str) -> Result<usize, DocError> {
        let mut steered = lock(&self.steered_rows);
        let queue = self.doc.read_queue()?;
        steered.retain(|row| queue.iter().any(|q| &q.id == row));
        let slot = queue
            .iter()
            .take_while(|row| steered.contains(&row.id))
            .count();
        steered.push(id.to_string());
        Ok(slot)
    }

    fn publish_queue(&self) {
        match self.doc.read_queue() {
            Ok(items) => {
                self.queue_tx.send_if_modified(|slot| {
                    if *slot == items {
                        false
                    } else {
                        *slot = items;
                        true
                    }
                });
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "queue read failed");
            }
        }
    }

    fn touch(&self) {
        self.last_access.store(now_ms(), Ordering::Relaxed);
    }

    pub fn connected(&self) -> bool {
        lock(&self.chat2).is_some()
    }

    pub fn write_user_message(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
    ) -> Result<(), DocError> {
        self.write_user_message_with_author(message_id, text, created_at, None, None)
    }

    pub fn write_user_message_with_author(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
        author_user_id: Option<&str>,
        author_name: Option<&str>,
    ) -> Result<(), DocError> {
        self.doc.write_user_message_with_author(
            message_id,
            &self.device_id,
            text,
            created_at,
            author_user_id,
            author_name,
        )
    }

    pub fn write_human_message_with_author(
        &self,
        message_id: &str,
        text: &str,
        created_at: i64,
        author_user_id: Option<&str>,
        author_name: Option<&str>,
    ) -> Result<(), DocError> {
        self.doc.write_human_message_with_author(
            message_id,
            &self.device_id,
            text,
            created_at,
            author_user_id,
            author_name,
        )
    }

    pub fn record_command_author(&self, author: cielon_proto::CommandAuthor) {
        let mut authors = lock(&self.command_authors);
        if authors.len() >= 1024 {
            authors.clear();
        }
        authors.insert(author.command_id.clone(), author);
    }

    pub fn cached_command_author(&self, command_id: &str) -> Option<cielon_proto::CommandAuthor> {
        lock(&self.command_authors).get(command_id).cloned()
    }

    pub fn record_queued_author(
        &self,
        message_id: &str,
        author_user_id: Option<String>,
        author_name: Option<String>,
    ) {
        self.record_queued_author_with_command(message_id, author_user_id, author_name, None);
    }

    pub fn record_queued_author_with_command(
        &self,
        message_id: &str,
        author_user_id: Option<String>,
        author_name: Option<String>,
        command_id: Option<String>,
    ) {
        if author_user_id.is_none() && author_name.is_none() && command_id.is_none() {
            return;
        }
        if author_user_id.is_some() || command_id.is_some() {
            let _ = self.doc.set_queued_meta(
                message_id,
                author_user_id.as_deref(),
                command_id.as_deref(),
            );
        }
        if author_user_id.is_some() || author_name.is_some() {
            let mut queued = lock(&self.queued_authors);
            if queued.len() >= 512 {
                queued.clear();
            }
            queued.insert(message_id.to_owned(), (author_user_id, author_name));
        }
    }

    pub fn take_queued_author(
        &self,
        message_id: &str,
    ) -> Option<(Option<String>, Option<String>)> {
        lock(&self.queued_authors).remove(message_id)
    }

    pub fn write_provider_switch(
        &self,
        from: (HarnessId, &str),
        to: (HarnessId, &str),
        created_at: i64,
        before_message_id: Option<&str>,
    ) -> Result<bool, DocError> {
        let ((from_id, from), (to_id, to)) = (from, to);
        let entries = self.doc.read_entries_shared()?;
        if entries.is_empty() {
            return Ok(false);
        }
        if latest_switch(&entries) == Some(Some(to_id)) {
            return Ok(false);
        }
        let id = format!("switch:{created_at}");
        let before = match before_message_id {
            Some(msg_id) => entries
                .iter()
                .rposition(|entry| entry.id == msg_id)
                .map_or(0, |ix| entries.len() - ix),
            None => entries
                .iter()
                .rev()
                .take_while(|entry| entry.role == MessageRole::User && !entry.human_only)
                .count(),
        };
        self.doc.insert_message_before_last(before, &SessionMessageEntry {
            id: id.clone(),
            role: MessageRole::System,
            parts: vec![MessagePart::Switch {
                id,
                from: from.to_string(),
                to: to.to_string(),
                from_harness: Some(from_id.as_str().to_owned()),
                to_harness: Some(to_id.as_str().to_owned()),
            }],
            created_at,
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
            author_user_id: None,
            author_name: None,
            human_only: false,
        })?;
        self.doc.mark_provider_switched()?;
        Ok(true)
    }

    pub fn mark_abandoned_streams(&self, note: &str) -> Result<Vec<(String, i64)>, DocError> {
        let mut stamped = Vec::new();
        let mut chips_changed = false;
        for entry in self.doc.read_entries_shared()? {
            if entry.role != MessageRole::Assistant || entry.device_id != self.device_id {
                continue;
            }
            for part in &entry.parts {
                if let MessagePart::Tool {
                    id,
                    subagent_status: Some(SubagentStatus::Running),
                    ..
                } = part
                {
                    chips_changed |=
                        self.doc
                            .update_subagent_chip(id, None, Some("failed"), None)?;
                }
            }
            if entry.status == Some(MessageStatus::Streaming)
                && self
                    .doc
                    .set_message_status(&entry.id, MessageStatus::Aborted)?
            {
                let part_id = format!("{}-recovery", entry.id);
                if let Err(err) = self.doc.append_error_part(&entry.id, &part_id, note) {
                    tracing::warn!(chat = %self.chat_id, error = %err, "recovery note append failed");
                }
                stamped.push((entry.id.clone(), entry.created_at));
            }
        }
        if chips_changed || !stamped.is_empty() {
            self.publish_messages();
        }
        Ok(stamped)
    }

    pub fn note_turn_failure(&self, key: &str, note: &str) -> Result<(), DocError> {
        let id = format!("{key}-interrupted");
        if self.doc.read_entries_shared()?.iter().any(|entry| entry.id == id) {
            return Ok(());
        }
        self.doc.push_message(&SessionMessageEntry {
            id: id.clone(),
            role: MessageRole::Assistant,
            parts: Vec::new(),
            created_at: now_ms(),
            device_id: self.device_id.clone(),
            status: Some(MessageStatus::Aborted),
            continuation_of: None,
            duration_ms: None,
            author_user_id: None,
            author_name: None,
            human_only: false,
        })?;
        self.doc
            .append_error_part(&id, &format!("{id}-note"), note)?;
        self.publish_messages();
        Ok(())
    }

    pub(crate) fn publish_messages(&self) {
        let _import = lock(&self.transcript_import);
        self.publish_messages_locked();
    }

    fn publish_messages_locked(&self) {
        self.mirror_dirty.store(false, Ordering::Release);
        match self.doc.read_entries_shared() {
            Ok(entries) => {
                let replay_baseline =
                    lock(&self.transcript_history).snapshot(self.doc.doc(), &entries);
                let joined = cielon_doc::join_continuation_shared(entries);
                self.messages_tx.send_replace(TranscriptSnapshot {
                    entries: Arc::new(joined),
                    replay_baseline: replay_baseline.clone(),
                });
            }
            Err(err) => {
                tracing::warn!(chat = %self.chat_id, error = %err, "transcript read failed");
            }
        }
    }

    pub(crate) fn import_transcript<T>(&self, import: impl FnOnce() -> T) -> T {
        let _guard = lock(&self.transcript_import);
        import()
    }

    fn publish_messages_if_watched(&self) {
        let _import = lock(&self.transcript_import);
        if self.messages_tx.receiver_count() == 0 {
            self.mirror_dirty.store(true, Ordering::Release);
            self.messages_tx.send_replace(TranscriptSnapshot::default());
            self.doc.set_keep_read_cache(false);
            *lock(&self.transcript_history) = Default::default();
        } else {
            self.publish_messages_locked();
        }
    }

    pub(crate) fn transcript_is_long(&self) -> bool {
        let bytes = self
            .snapshot_bytes
            .load(Ordering::Relaxed)
            .max(self.persistence.as_ref().map_or(0, |p| p.snapshot_bytes()));
        bytes >= LONG_TRANSCRIPT_BYTES
    }

    fn resident_estimate(&self) -> usize {
        let bytes = self
            .snapshot_bytes
            .load(Ordering::Relaxed)
            .max(self.persistence.as_ref().map_or(0, |p| p.snapshot_bytes()));
        (bytes * RESIDENT_BYTES_PER_SNAPSHOT_BYTE).max(DOC_RESIDENT_FLOOR_BYTES)
            + self.doc.cached_bytes()
    }
}

impl DocHost {
    pub(crate) fn downgrade(&self) -> WeakDocHost {
        WeakDocHost(Arc::downgrade(&self.inner))
    }

    pub fn new(store: Arc<DocsStore>, config: DocHostConfig) -> Self {
        let host = Self {
            inner: Arc::new(DocHostInner {
                store,
                config,
                sessions: Mutex::new(None),
                quiesced: AtomicBool::new(false),
                boot_recovery_finished: AtomicBool::new(false),
                quiesce_generation: AtomicU64::new(0),
                #[cfg(test)]
                wake_checks: AtomicUsize::new(0),
                dispatching: Arc::new(AtomicUsize::new(0)),
                workspace: OnceLock::new(),
                org_sync: Mutex::new(None),
                chat2_read_only: Mutex::new(HashSet::new()),
                repos: OnceLock::new(),
                project_action_runtime: OnceLock::new(),
                shutdown: CancellationToken::new(),
                edge_disconnected: AtomicBool::new(false),
                sync_kick: Arc::new(tokio::sync::Notify::new()),
                remote_wake_kick: Arc::new(tokio::sync::Notify::new()),
                #[cfg(test)]
                scheduler_passes: AtomicUsize::new(0),
                #[cfg(test)]
                remote_wake_scans: AtomicUsize::new(0),
                #[cfg(test)]
                provider_auth_test_override: Mutex::new(None),
                provider_accounts: OnceLock::new(),
                provider_broker: OnceLock::new(),
                last_turn_author: Mutex::new(HashMap::new()),
                delegated_command_origins: Mutex::new(HashMap::new()),
                delegated_message_origins: Mutex::new(HashMap::new()),
                tasks: TaskTracker::new(),
                handles: Mutex::new(HashMap::new()),
                document_loads: AtomicU64::new(0),
                focus_clock: AtomicU64::new(0),
                opening: Mutex::new(()),
                seeding: Mutex::new(HashSet::new()),
                seed_waiting: Mutex::new(HashSet::new()),
                drain_waiting: Mutex::new(HashSet::new()),
                sidecar_queue: Mutex::new(HashMap::new()),
                uploads: OnceLock::new(),
                connectivity: OnceLock::new(),
                connectivity_started: AtomicBool::new(false),
                workspace_wired: tokio::sync::Notify::new(),
                transfers: watch::channel(Vec::new()).0,
                held_active: Mutex::new(HashSet::new()),
                held_gate: Mutex::new(()),
                held_kick: tokio::sync::Notify::new(),
                held_status: watch::channel(Vec::new()).0,
                store_looks: Mutex::new(HashMap::new()),
                connectivity_grace: Mutex::new(DegradeGrace::default()),
                executing: Mutex::new(HashSet::new()),
                links: OnceLock::new(),
                http: reqwest::Client::builder()
                    .pool_max_idle_per_host(2)
                    .pool_idle_timeout(std::time::Duration::from_secs(10))
                    .connect_timeout(std::time::Duration::from_secs(15))
                    .read_timeout(std::time::Duration::from_secs(30))
                    .timeout(std::time::Duration::from_secs(30))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new()),
            }),
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            host.spawn_sync_scheduler();
            host.spawn_remote_wake_delivery();
            host.resume_pending_sidecar_corrections();
        }
        host
    }

    pub(crate) fn spawn_worker(&self, fut: impl std::future::Future<Output = ()> + Send + 'static) {
        let cancel = self.inner.shutdown.clone();
        self.inner.tasks.spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = fut => {}
            }
        });
    }

    fn spawn_worker_on(
        &self,
        runtime: &tokio::runtime::Handle,
        fut: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let cancel = self.inner.shutdown.clone();
        self.inner.tasks.spawn_on(
            async move {
                tokio::select! {
                    _ = cancel.cancelled() => {}
                    _ = fut => {}
                }
            },
            runtime,
        );
    }

    fn sessions(&self) -> Option<SessionsEngine> {
        lock(&self.inner.sessions).clone()
    }

    fn dispatch_guard(&self) -> Option<DispatchGuard> {
        self.inner.dispatching.fetch_add(1, Ordering::SeqCst);
        let guard = DispatchGuard(self.inner.dispatching.clone());
        (!self.inner.quiesced.load(Ordering::SeqCst)).then_some(guard)
    }

    pub async fn quiesce_for_sleep(&self) -> Result<(), String> {
        let generation = self.inner.quiesce_generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.quiesced.store(true, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.inner.dispatching.load(Ordering::SeqCst) > 0 {
            if tokio::time::Instant::now() >= deadline {
                self.lift_quiesce();
                return Err("work is still being dispatched".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let running = self
            .sessions()
            .map_or(0, |sessions| sessions.active_count());
        let background = self
            .sessions()
            .map_or(0, |sessions| sessions.background_count());
        let busy = if running > 0 {
            Some(format!("{running} chat(s) have a turn in flight"))
        } else if background > 0 {
            Some(format!("{background} chat(s) have background work running"))
        } else if self.has_waiting_commands() {
            Some("a message is waiting to run".to_string())
        } else {
            None
        };
        if let Some(why) = busy {
            self.lift_quiesce();
            return Err(why);
        }
        if let Err(why) = self.checkpoint_relayed_chats_for_sleep().await {
            self.lift_quiesce();
            return Err(why);
        }
        let host = self.clone();
        self.spawn_worker(async move {
            tokio::time::sleep(QUIESCE_LEASE).await;
            if host.inner.quiesce_generation.load(Ordering::SeqCst) == generation {
                tracing::warn!(
                    "quiesced for a sleep that never stopped this engine; resuming work"
                );
                host.lift_quiesce();
            }
        });
        Ok(())
    }

    pub fn hold_work(&self) {
        self.inner.quiesced.store(true, Ordering::SeqCst);
    }

    pub fn lift_quiesce(&self) {
        self.inner.boot_recovery_finished.store(true, Ordering::Release);
        if !self.inner.quiesced.swap(false, Ordering::SeqCst) {
            return;
        }
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
    }

    async fn settle_rolled_back_turn(&self, weak: Weak<ChatDocHandle>) {
        const CATCH_UP_WAIT: std::time::Duration = std::time::Duration::from_secs(120);
        let deadline = tokio::time::Instant::now() + CATCH_UP_WAIT;
        let handle = loop {
            let Some(handle) = weak.upgrade() else {
                return;
            };
            let caught_up = self.inner.config.edge.is_none()
                || lock(&handle.chat2).as_ref().is_some_and(|c| c.caught_up());
            if caught_up {
                break handle;
            }
            drop(handle);
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        };
        let Some(sessions) = self.sessions() else {
            return;
        };
        if !self.is_host(&handle.chat_id)
            || sessions.has_run(&handle.chat_id)
            || sessions.reviving(&handle.chat_id)
        {
            return;
        }
        let Ok(commands) = handle.doc.read_commands() else {
            return;
        };
        let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(true);
        if commands.iter().any(|c| {
            c.status == SessionCommandStatus::Pending || lock(&self.inner.executing).contains(&c.id)
        }) {
            return;
        }
        let stamped = match handle.mark_abandoned_streams(ROLLED_BACK_NOTE) {
            Ok(stamped) => stamped,
            Err(err) => {
                tracing::warn!(chat = %handle.chat_id, error = %err, "settling a lost turn failed");
                return;
            }
        };
        if !stamped.is_empty() {
            tracing::warn!(chat = %handle.chat_id, "a turn was lost with this machine's disk");
            return;
        }
        let Ok(entries) = handle.doc.read_entries_shared() else {
            return;
        };
        let Some(last) = entries
            .last()
            .filter(|entry| entry.role == MessageRole::User && !entry.human_only)
        else {
            return;
        };
        let lost = commands.iter().any(|c| {
            matches!(&c.payload, SessionCommandPayload::Run { message_id, .. } if *message_id == last.id)
                && c.status == SessionCommandStatus::Applied
                && !is_processed(&c.id)
        });
        if lost {
            tracing::warn!(chat = %handle.chat_id, "a turn was lost with this machine's disk");
            if let Err(err) = handle.note_turn_failure(&last.id, ROLLED_BACK_NOTE) {
                tracing::warn!(chat = %handle.chat_id, error = %err, "noting a lost turn failed");
            }
        }
    }

    pub(crate) fn has_waiting_commands(&self) -> bool {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
        handles.iter().any(|handle| {
            self.is_host(&handle.chat_id)
                && handle.doc.read_commands().is_ok_and(|commands| {
                    commands
                        .iter()
                        .any(|c| c.status == SessionCommandStatus::Pending && !is_processed(&c.id))
                })
        })
    }

    pub fn set_sessions(&self, sessions: SessionsEngine) {
        let statuses = sessions.watch_sessions();
        {
            let mut slot = lock(&self.inner.sessions);
            if slot.is_none() {
                *slot = Some(sessions);
            }
        }
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
        self.spawn_queue_flush_watcher(statuses);
    }

    fn spawn_queue_flush_watcher(&self, mut statuses: watch::Receiver<Vec<cielon_proto::Session>>) {
        let host = self.clone();
        self.spawn_worker(async move {
            while statuses.changed().await.is_ok() {
                let handles: Vec<_> = lock(&host.inner.handles).values().cloned().collect();
                for handle in handles {
                    host.drain_queue(&handle).await;
                }
            }
        });
    }

    pub async fn shutdown_workers(&self) {
        self.inner.shutdown.cancel();
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
        let clients: Vec<_> = lock(&self.inner.handles)
            .values()
            .filter_map(|handle| lock(&handle.chat2).take())
            .collect();
        futures::future::join_all(clients.into_iter().map(|client| client.shutdown())).await;
        let host = self.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || host.flush_all()).await {
            tracing::error!(%error, "shutdown snapshot flush failed");
        }
        let handles = std::mem::take(&mut *lock(&self.inner.handles));
        drop(handles);
        lock(&self.inner.seeding).clear();
        lock(&self.inner.seed_waiting).clear();
        lock(&self.inner.sessions).take();
    }

    pub fn pause_all_queues(&self) {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            handle.queue_paused.store(true, Ordering::Release);
        }
    }

    #[doc(hidden)]
    pub fn retirement_probe(&self) -> Box<dyn Fn() -> bool + Send + Sync> {
        let weak = Arc::downgrade(&self.inner);
        Box::new(move || weak.upgrade().is_none())
    }

    pub(crate) fn track_worktrees(
        &self,
        storage: &crate::worktree_storage::Storage,
        profile: &std::path::Path,
    ) {
        let observer = Arc::downgrade(&self.inner);
        let updater = observer.clone();
        let slot_updater = observer.clone();
        storage.attach(
            profile,
            Box::new(move |path, probe| {
                let inner = observer
                    .upgrade()
                    .ok_or_else(|| anyhow::anyhow!("Host stopped"))?;
                let host = DocHost { inner };
                let workspace = host
                    .workspace()
                    .ok_or_else(|| anyhow::anyhow!("Workspace unavailable"))?;
                let mut state = crate::worktree_storage::Activity {
                    archived: true,
                    ..Default::default()
                };
                for chat in workspace.read_chats()? {
                    if chat.device_id != host.device_id() {
                        continue;
                    }
                    let Some(cwd) = chat.cwd.as_deref() else {
                        continue;
                    };
                    let Ok(relative) = std::path::Path::new(cwd).strip_prefix(path) else {
                        continue;
                    };
                    state.archived &= chat.archived;
                    state.busy |= matches!(
                        chat.sleep_state(chrono::Utc::now()),
                        cielon_proto::SleepState::Asleep { .. }
                    );
                    if let Some(sessions) = lock(&host.inner.sessions).as_ref() {
                        state.busy |= sessions.turn_in_flight(&chat.id)
                            || sessions.holds_background_work(&chat.id);
                    }
                    if probe {
                        let handle = host.open_local(&chat.id)?;
                        state.busy |= !handle.doc.read_queue()?.is_empty()
                            || handle.doc.read_commands()?.iter().any(|cmd| {
                                cmd.status == SessionCommandStatus::Pending
                                    && !host.inner.store.is_processed(&cmd.id).unwrap_or(false)
                            });
                    }
                    if let Some(title) = chat.title {
                        state.titles.push(title);
                    }
                    state.bindings.insert(chat.id, relative.to_owned());
                }
                Ok(state)
            }),
            Box::new(move |path, checkout| {
                let inner = updater
                    .upgrade()
                    .ok_or_else(|| anyhow::anyhow!("Host stopped"))?;
                let host = DocHost { inner };
                let workspace = host
                    .workspace()
                    .ok_or_else(|| anyhow::anyhow!("Workspace unavailable"))?;
                for chat in workspace.read_chats()? {
                    if chat.device_id == host.device_id()
                        && chat
                            .cwd
                            .as_deref()
                            .is_some_and(|cwd| std::path::Path::new(cwd).starts_with(path))
                        && chat.checkout_id.as_deref() != Some(checkout)
                    {
                        workspace.set_chat_checkout(&chat.id, checkout)?;
                    }
                }
                Ok(())
            }),
        );
        storage.set_slot_rebind(Box::new(
            move |slot_path, sleeping_path, active_branch, sleeping_entry_id| {
                let inner = slot_updater
                    .upgrade()
                    .ok_or_else(|| anyhow::anyhow!("Host stopped"))?;
                let host = DocHost { inner };
                let workspace = host
                    .workspace()
                    .ok_or_else(|| anyhow::anyhow!("Workspace unavailable"))?;
                let expected_branch = active_branch.map(str::trim).filter(|b| !b.is_empty());
                let sleeping_str = sleeping_path.to_string_lossy().into_owned();
                let chats = workspace.read_chats()?;
                for chat in &chats {
                    if chat.device_id != host.device_id() {
                        continue;
                    }
                    if let Some(cwd) = chat.cwd.as_deref()
                        && let Some(rebound) = rebase_worktree_cwd(cwd, slot_path, sleeping_path)
                    {
                        let branch_matches = match expected_branch {
                            Some(b) => match chat
                                .branch
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                Some(cb) => cb == b,
                                None => true,
                            },
                            None => true,
                        };
                        if branch_matches && rebound != cwd {
                            workspace.set_chat_cwd(&chat.id, &rebound)?;
                        }
                    }
                    if chat.is_navigator()
                        && let Ok(Some(mut board)) = host.mission_board(&chat.id)
                    {
                        let mut changed = false;
                        for task in &mut board.tasks {
                            if task.worktree_hibernated {
                                continue;
                            }
                            let Some(wt) = task.worktree_path.as_deref() else {
                                continue;
                            };
                            if rebase_worktree_cwd(wt, slot_path, sleeping_path).is_none() {
                                continue;
                            }
                            let branch_matches = match expected_branch {
                                Some(b) => match task
                                    .branch
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                {
                                    Some(tb) => tb == b,
                                    None => true,
                                },
                                None => true,
                            };
                            if !branch_matches {
                                continue;
                            }
                            task.worktree_path = Some(sleeping_str.clone());
                            if let Some(id) = sleeping_entry_id {
                                task.worktree_id = Some(id.to_owned());
                            }
                            task.worktree_hibernated = true;
                            task.updated_at = chrono::Utc::now();
                            changed = true;
                        }
                        if changed {
                            host.set_mission_board(&chat.id, &board)?;
                        }
                    }
                }
                Ok(())
            },
        ));
        storage.start(self.inner.shutdown.clone());
    }

    pub fn set_repos(&self, repos: crate::repos::Repos) {
        let _ = self.inner.repos.set(repos);
    }

    pub fn set_org_sync(&self, org_sync: crate::org_sync::OrgSync) {
        let mut rx = org_sync.watch_shares();
        *lock(&self.inner.org_sync) = Some(org_sync);
        if tokio::runtime::Handle::try_current().is_ok() {
            let weak_host = self.downgrade();
            self.spawn_worker(async move {
                while rx.changed().await.is_ok() {
                    let Some(host) = weak_host.upgrade() else {
                        return;
                    };
                    let handles: Vec<_> = lock(&host.inner.handles).values().cloned().collect();
                    for handle in handles {
                        match host.org_read_only_override(&handle.chat_id) {
                            Some(ro) => {
                                let grant_writable = host.has_active_control_grant(&handle.chat_id);
                                let was_cached = host.is_chat2_read_only_cached(&handle.chat_id);
                                let client_was_ro = lock(&handle.chat2)
                                    .as_ref()
                                    .map(cielon_sync::ChatClient::is_read_only);
                                if let Some(client) = lock(&handle.chat2).as_ref() {
                                    client.set_control_grant_writable(grant_writable);
                                    client.set_read_only(ro);
                                    host.set_chat2_read_only_cached(
                                        &handle.chat_id,
                                        client.is_read_only(),
                                    );
                                    if was_cached != ro
                                        || client_was_ro.is_some_and(|prev| prev != ro)
                                    {
                                        client.redial();
                                    }
                                } else {
                                    host.set_chat2_read_only_cached(&handle.chat_id, ro);
                                }
                            }
                            None => {
                                let was_cached = host.is_chat2_read_only_cached(&handle.chat_id);
                                let client_was_ro = lock(&handle.chat2)
                                    .as_ref()
                                    .is_some_and(cielon_sync::ChatClient::is_read_only);
                                if was_cached || client_was_ro {
                                    host.set_chat2_read_only_cached(&handle.chat_id, false);
                                    if let Some(client) = lock(&handle.chat2).as_ref() {
                                        client.set_control_grant_writable(false);
                                        client.set_read_only(false);
                                        client.redial();
                                    }
                                }
                            }
                        }
                        // Bind outside `if let` so the `handle.relay` guard drops before
                        // `refresh_relay_mode`, which locks `handle.chat2` and can re-lock
                        // `handle.relay` via `spawn_chat2_checkpoint`.
                        let relay_state = lock(&handle.relay).clone();
                        if let Some(relay_state) = relay_state {
                            host.refresh_relay_mode(&handle, &relay_state);
                        }
                    }
                }
            });
        }
    }

    pub fn org_sync(&self) -> Option<crate::org_sync::OrgSync> {
        lock(&self.inner.org_sync).clone()
    }

    pub fn edge_config(&self) -> Option<EdgeConfig> {
        self.inner.config.edge.clone()
    }

    fn has_active_control_grant(&self, chat_id: &str) -> bool {
        let Some(org_sync) = self.org_sync() else {
            return false;
        };
        if let Some(share) = org_sync.share_for(chat_id) {
            return !share.frozen
                && !share.archived
                && share.supports_control_grants
                && org_sync.has_active_control_grant_for_current_user(&share.chat_id);
        }
        if let Some(ws) = self.workspace()
            && let Ok(Some(chat)) = ws.chat(chat_id)
            && let Some(parent) = chat.parent_chat_id.as_deref()
            && let Some(parent_share) = org_sync.share_for(parent)
        {
            return !parent_share.frozen
                && !parent_share.archived
                && parent_share.supports_control_grants
                && org_sync.has_active_control_grant_for_current_user(&parent_share.chat_id);
        }
        false
    }

    fn org_read_only_override(&self, chat_id: &str) -> Option<bool> {
        let org_sync = self.org_sync()?;
        if let Some(share) = org_sync.share_for(chat_id) {
            if share.role == cielon_proto::ShareRole::Owner && !share.frozen {
                return Some(false);
            }
            if !share.is_read_only() {
                return Some(false);
            }
            if !share.frozen
                && !share.archived
                && share.supports_control_grants
                && org_sync.has_active_control_grant_for_current_user(&share.chat_id)
            {
                return Some(false);
            }
            return Some(true);
        }
        if let Some(ws) = self.workspace()
            && let Ok(Some(chat)) = ws.chat(chat_id)
            && let Some(parent) = chat.parent_chat_id.as_deref()
            && let Some(parent_share) = org_sync.share_for(parent)
        {
            if parent_share.role == cielon_proto::ShareRole::Owner && !parent_share.frozen {
                return Some(false);
            }
            if !parent_share.is_read_only() {
                return Some(false);
            }
            if !parent_share.frozen
                && !parent_share.archived
                && parent_share.supports_control_grants
                && org_sync.has_active_control_grant_for_current_user(&parent_share.chat_id)
            {
                return Some(false);
            }
            return Some(true);
        }
        None
    }

    fn is_chat2_read_only_cached(&self, chat_id: &str) -> bool {
        lock(&self.inner.chat2_read_only).contains(chat_id)
    }

    fn set_chat2_read_only_cached(&self, chat_id: &str, read_only: bool) {
        let mut guard = lock(&self.inner.chat2_read_only);
        if read_only {
            guard.insert(chat_id.to_string());
        } else {
            guard.remove(chat_id);
        }
    }

    pub fn is_read_only(&self, chat_id: &str) -> bool {
        if let Some(ro) = self.org_read_only_override(chat_id) {
            return ro;
        }
        // Check the cached ChatClient read-only flag instead of locking `inner.handles`,
        // because eviction (`pinned` -> `is_host` -> `is_read_only`) holds `inner.handles`.
        lock(&self.inner.chat2_read_only).contains(chat_id)
    }

    pub fn ensure_writable(&self, chat_id: &str) -> Result<(), EngineError> {
        if self.is_read_only(chat_id) {
            return Err(EngineError::PermissionDenied("read_only".into()));
        }
        Ok(())
    }

    pub fn merge_comment_if_open(&self, chat_id: &str, comment: cielon_proto::SessionComment) {
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        if let Some(handle) = handle {
            handle.chat2_merge_comments(comment.watermark(), vec![comment]);
        }
    }

    pub fn merge_reaction_if_open(&self, chat_id: &str, reaction: cielon_proto::MessageReaction) {
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        if let Some(handle) = handle {
            handle.chat2_merge_reactions(reaction.watermark(), vec![reaction]);
        }
    }

    pub fn merge_proposal_if_open(
        &self,
        chat_id: &str,
        proposal: cielon_proto::SessionProposal,
        current_room_head_seq: u64,
    ) {
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        if let Some(handle) = handle {
            handle.chat2_merge_proposals(
                proposal.watermark(),
                current_room_head_seq,
                vec![proposal],
            );
        }
    }

    pub fn merge_control_grant_if_open(&self, chat_id: &str, grant: cielon_proto::ControlGrant) {
        if let Some(org) = self.org_sync() {
            org.record_control_grant_update(chat_id, grant.clone());
        }
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        if let Some(handle) = handle {
            handle.chat2_merge_control_grants(grant.watermark(), None, vec![grant]);
            let writable = self.has_active_control_grant(chat_id);
            handle.set_control_grant_writable(writable);
            if let Some(client) = lock(&handle.chat2).as_ref() {
                self.set_chat2_read_only_cached(chat_id, client.is_read_only());
            }
        }
    }

    pub fn set_project_action_runtime(
        &self,
        project_actions: ProjectActionsStore,
        terminals: Terminals,
    ) {
        let _ = self
            .inner
            .project_action_runtime
            .set((project_actions, terminals));
    }

    pub fn set_uploads(&self, uploads: crate::uploads::Uploads) {
        let _ = self.inner.uploads.set(uploads);
        if tokio::runtime::Handle::try_current().is_ok() {
            self.resume_held_sends();
        }
    }

    pub fn set_links(&self, links: Arc<cielon_rpc::LinkCache>) {
        let _ = self.inner.links.set(links);
    }

    pub fn boot_recovery_finished(&self) {
        self.inner.boot_recovery_finished.store(true, Ordering::Release);
        self.kick_drains();
    }

    fn thaw_recovered_queue(&self, handle: &ChatDocHandle, sessions: &SessionsEngine) {
        if !handle.queue_frozen_by_recovery.load(Ordering::Acquire)
            || !cielon_proto::is_cloud_device(&self.inner.config.device_id, "")
            || !self.inner.boot_recovery_finished.load(Ordering::Acquire)
            || sessions.revival_pending(&handle.chat_id)
        {
            return;
        }
        if handle.queue_frozen_by_recovery.swap(false, Ordering::AcqRel) {
            handle.queue_paused.store(false, Ordering::Release);
        }
    }

    pub fn kick_drains(&self) {
        let handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            let host = self.clone();
            self.spawn_worker(async move {
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
            });
        }
    }

    pub fn set_workspace(&self, workspace: WorkspaceHost) {
        let chats = workspace.watch_chats();
        if self.inner.workspace.set(workspace).is_ok() {
            self.inner.workspace_wired.notify_one();
            self.spawn_cutover_watcher(chats);
            self.spawn_migration_sweep();
            self.kick_sync();
            self.inner.remote_wake_kick.notify_one();
        }
    }

    fn spawn_migration_sweep(&self) {
        const TICK: std::time::Duration = std::time::Duration::from_secs(30);
        const RETRY_GAP_MS: i64 = 10 * 60 * 1000;
        let host = self.clone();
        self.spawn_worker(async move {
            let mut attempted: HashMap<String, i64> = HashMap::new();
            loop {
                tokio::time::sleep(TICK).await;
                let Some(edge) = host.inner.config.edge.clone() else {
                    return;
                };
                let Some(ws) = host.workspace() else { continue };
                let chats: Vec<cielon_proto::Chat> = ws.watch_chats().borrow().clone();
                let device = host.inner.config.device_id.clone();
                let now = now_ms();
                let candidate = chats.into_iter().find(|c| {
                    c.device_id == device
                        && c.room_gen.unwrap_or(1) < 2
                        && !attempted
                            .get(&c.id)
                            .is_some_and(|t| now - *t <= RETRY_GAP_MS)
                });
                let Some(chat) = candidate else { continue };
                attempted.insert(chat.id.clone(), now);
                let cached = lock(&host.inner.handles).get(&chat.id).cloned();
                match cached {
                    Some(handle) => {
                        if handle.room_gen < 2 && !handle.retired.load(Ordering::Relaxed) {
                            tracing::debug!(chat = %chat.id, "migration sweep: arming seed on warm s2 chat");
                            host.spawn_chat2_seed_when_quiet(edge, &chat.id, &handle);
                        }
                    }
                    None => {
                        tracing::debug!(chat = %chat.id, "migration sweep: opening cold s2 chat to seed");
                        if let Err(err) = host.open_async(&chat.id).await {
                            tracing::warn!(chat = %chat.id, error = %err, "migration sweep open failed");
                        }
                    }
                }
            }
        });
    }

    fn spawn_cutover_watcher(&self, mut chats: watch::Receiver<Vec<cielon_proto::Chat>>) {
        let host = self.clone();
        self.spawn_worker(async move {
            loop {
                if chats.changed().await.is_err() {
                    return;
                }
                let flipped: Vec<String> = chats
                    .borrow_and_update()
                    .iter()
                    .filter(|c| c.room_gen.unwrap_or(1) >= 2)
                    .map(|c| c.id.clone())
                    .collect();
                if flipped.is_empty() {
                    continue;
                }
                let mut dropped: Vec<String> = Vec::new();
                let mut stuck_live: Vec<(String, Arc<ChatDocHandle>)> = Vec::new();
                {
                    let mut handles = lock(&host.inner.handles);
                    for chat_id in flipped {
                        let Some(handle) = handles.get(&chat_id) else {
                            continue;
                        };
                        if handle.room_gen >= 2 {
                            continue;
                        }
                        let live_writer = Arc::strong_count(&handle.doc) > 1;
                        if live_writer {
                            stuck_live.push((chat_id, handle.clone()));
                            continue;
                        }
                        handle.retired.store(true, Ordering::Relaxed);
                        handles.remove(&chat_id);
                        tracing::info!(chat = %chat_id,
                            "s2 handle dropped on chat2 cutover; watchers resubscribe onto the new room");
                        dropped.push(chat_id);
                    }
                }
                for (chat_id, handle) in stuck_live {
                    if host.is_host(&chat_id)
                        && let Some(edge) = host.inner.config.edge.clone()
                    {
                        host.spawn_chat2_seed_when_quiet(edge, &chat_id, &handle);
                    }
                }
                for chat_id in dropped {
                    if !host.is_host(&chat_id) {
                        continue;
                    }
                    match host.open_async(&chat_id).await {
                        Ok(_) => tracing::info!(chat = %chat_id,
                            "reopened as chat2 after cutover drop (host, pending work possible)"),
                        Err(err) => tracing::warn!(chat = %chat_id, error = %err,
                            "chat2 reopen after cutover drop failed"),
                    }
                }
            }
        });
    }

    pub fn workspace(&self) -> Option<&WorkspaceHost> {
        self.inner.workspace.get()
    }

    pub fn device_id(&self) -> &str {
        &self.inner.config.device_id
    }

    /// Returns an already-open document handle with a brief `handles` lock lookup.
    /// Never acquires the global `opening` mutex or touches SQLite.
    pub fn get_open(&self, chat_id: &str) -> Option<Arc<ChatDocHandle>> {
        let handle = lock(&self.inner.handles).get(chat_id).cloned()?;
        if handle.retired.load(Ordering::Relaxed) {
            return None;
        }
        Some(handle)
    }

    pub fn open(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        let handle = self.open_local(chat_id)?;
        Self::note_reopen(&handle);
        self.activate_sync(&handle);
        Ok(handle)
    }

    /// Async variant of [`Self::open`] that never blocks a Tokio worker thread on the
    /// global `opening` mutex, SQLite snapshot loading, or Loro import/compaction.
    pub async fn open_async(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        if chat_id.is_empty() {
            return Err(EngineError::Other("a chat needs an id".into()));
        }
        if let Some(handle) = self.get_open(chat_id)
            && handle.room_gen >= 2
        {
            handle.touch();
            Self::note_reopen(&handle);
            self.activate_sync(&handle);
            return Ok(handle);
        }
        let host = self.clone();
        let id = chat_id.to_owned();
        tokio::task::spawn_blocking(move || host.open(&id))
            .await
            .map_err(|e| EngineError::Other(format!("doc open task failed: {e}")))?
    }

    /// Async variant of [`Self::open_local`] for background workers and schedulers.
    pub async fn open_local_async(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        if chat_id.is_empty() {
            return Err(EngineError::Other("a chat needs an id".into()));
        }
        if let Some(handle) = self.get_open(chat_id)
            && handle.room_gen >= 2
        {
            handle.touch();
            return Ok(handle);
        }
        let host = self.clone();
        let id = chat_id.to_owned();
        tokio::task::spawn_blocking(move || host.open_local(&id))
            .await
            .map_err(|e| EngineError::Other(format!("doc open_local task failed: {e}")))?
    }

    pub fn focus_chat(&self, chat_id: &str) -> Result<(), EngineError> {
        let handle = self.open_local(chat_id)?;
        let focus = self.inner.focus_clock.fetch_add(1, Ordering::AcqRel) + 1;
        handle.last_focus.fetch_max(focus, Ordering::AcqRel);
        Self::note_reopen(&handle);
        self.activate_sync(&handle);
        Ok(())
    }

    pub async fn focus_chat_async(&self, chat_id: &str) -> Result<(), EngineError> {
        let handle = self.open_local_async(chat_id).await?;
        let focus = self.inner.focus_clock.fetch_add(1, Ordering::AcqRel) + 1;
        handle.last_focus.fetch_max(focus, Ordering::AcqRel);
        Self::note_reopen(&handle);
        self.activate_sync(&handle);
        Ok(())
    }

    fn note_reopen(handle: &ChatDocHandle) {
        lock(&handle.reopen).opened = now_ms();
    }

    fn serve_reopen(&self, handle: &ChatDocHandle) -> bool {
        let (opened, pending) = {
            let reopen = lock(&handle.reopen);
            (reopen.opened, reopen.pending.is_some())
        };
        if opened == 0 && !pending {
            return false;
        }
        if !pending && self.is_host(&handle.chat_id) {
            lock(&handle.reopen).opened = 0;
            return false;
        }
        let relay = lock(&handle.relay).clone();
        let client = lock(&handle.chat2);
        let mut reopen = lock(&handle.reopen);
        let opened = std::mem::take(&mut reopen.opened);
        let Some(client) = client.as_ref() else {
            reopen.pending = None;
            return false;
        };
        let now = now_ms();
        if opened != 0
            && reopen.pending.is_none()
            && now - reopen.asked_at >= REOPEN_REFRESH_SPACING_MS
        {
            reopen.asked_at = now;
            let catch_up = client.request_catch_up();
            let host = relay
                .as_ref()
                .filter(|_| client.relay_room())
                .map(|state| state.relay.ask_host());
            reopen.pending = Some(PendingRefresh { catch_up, host, since: now });
            tracing::info!(chat = %handle.chat_id, asks_host = host.is_some(),
                "chat2 reopened while connected; asking the room for anything missed");
        }
        let Some(pending) = reopen.pending else {
            return false;
        };
        let caught_up = client.catch_up_completed(pending.catch_up);
        let answered = pending.host.is_none_or(|ticket| {
            relay.as_ref().is_some_and(|state| state.relay.host_answered(ticket))
        });
        let elapsed_ms = now - pending.since;
        if caught_up && answered {
            reopen.pending = None;
            tracing::info!(chat = %handle.chat_id, elapsed_ms, host_asked = pending.host.is_some(),
                "chat2 reopen: caught up");
            return false;
        }
        if elapsed_ms < REOPEN_REFRESH_DEADLINE_MS {
            return true;
        }
        reopen.pending = None;
        if caught_up {
            tracing::info!(chat = %handle.chat_id, elapsed_ms,
                "chat2 reopen: rows caught up; the host hasn't answered yet");
        } else {
            tracing::info!(chat = %handle.chat_id, elapsed_ms,
                "chat2 reopen: catch-up didn't finish; redialing");
            client.redial();
        }
        false
    }

    pub fn open_local(&self, chat_id: &str) -> Result<Arc<ChatDocHandle>, EngineError> {
        if chat_id.is_empty() {
            return Err(EngineError::Other("a chat needs an id".into()));
        }
        let chat_row = self
            .workspace()
            .and_then(|w| w.chat(chat_id).ok().flatten());
        let registry_gen = match chat_row.as_ref() {
            Some(row) => row.room_gen.unwrap_or(1),
            None => 2,
        };
        {
            let mut handles = lock(&self.inner.handles);
            if let Some(handle) = handles.get(chat_id) {
                let stale = registry_gen >= 2 && handle.room_gen < 2;
                if (stale || handle.retired.load(Ordering::Relaxed)) && !self.pinned(handle) {
                    handle.retired.store(true, Ordering::Relaxed);
                    handles.remove(chat_id);
                } else {
                    handle.touch();
                    return Ok(handle.clone());
                }
            }
        }
        let opening = lock(&self.inner.opening);
        if let Some(handle) = lock(&self.inner.handles).get(chat_id) {
            handle.touch();
            return Ok(handle.clone());
        }
        self.inner.document_loads.fetch_add(1, Ordering::Relaxed);
        let stored = self.inner.store.load_snapshot_with_cursor(chat_id)?;
        let stored_epoch = stored.as_ref().map(|(_, _, e)| *e).unwrap_or(0);
        let room_gen = if stored_epoch >= crate::chat2_host::CHAT2_DOC_EPOCH {
            if registry_gen < 2
                && let Some(ws) = self.workspace()
            {
                let _ = ws.set_chat_room_gen(chat_id, 2);
                tracing::info!(chat = %chat_id,
                    "completed interrupted chat2 flip (local epoch 2, registry said s2)");
            }
            2
        } else {
            registry_gen
        };
        let deferred_adoption = room_gen >= 2
            && stored_epoch < crate::chat2_host::CHAT2_DOC_EPOCH
            && self.inner.config.edge.is_none()
            && stored.is_some();
        let mut snapshot_len = 0usize;
        let mut chat2_cursor = 0u64;
        let mut requeue_commands: Vec<SessionCommandEntry> = Vec::new();
        let doc = if room_gen >= 2 {
            match stored {
                Some((bytes, cursor, epoch)) if epoch >= crate::chat2_host::CHAT2_DOC_EPOCH => {
                    snapshot_len = bytes.len();
                    chat2_cursor = cursor;
                    let raw = loro::LoroDoc::new();
                    raw.import(&bytes)
                        .map_err(|e| EngineError::Other(format!("snapshot import failed: {e}")))?;
                    SessionDoc::from_doc(raw)
                }
                Some((bytes, _cursor, epoch)) if self.inner.config.edge.is_none() => {
                    tracing::info!(chat = %chat_id, old_epoch = epoch,
                        "chat2 adopt deferred (no edge configured)");
                    snapshot_len = bytes.len();
                    let raw = loro::LoroDoc::new();
                    raw.import(&bytes)
                        .map_err(|e| EngineError::Other(format!("snapshot import failed: {e}")))?;
                    SessionDoc::from_doc(raw)
                }
                Some((bytes, _cursor, epoch)) => {
                    tracing::info!(chat = %chat_id, old_epoch = epoch,
                        "chat2 adopt: discarding pre-chat2 local doc (rollback copy kept)");
                    let rollback_id = format!("{chat_id}.pre-chat2");
                    if matches!(self.inner.store.load_snapshot(&rollback_id), Ok(None)) {
                        let _ = self.inner.store.save_snapshot(&rollback_id, &bytes);
                    }
                    if let Ok(raw) = {
                        let old = loro::LoroDoc::new();
                        old.import(&bytes).map(|_| old)
                    } {
                        let old_doc = SessionDoc::from_doc(raw);
                        if let Ok(commands) = old_doc.read_commands() {
                            requeue_commands = commands
                                .into_iter()
                                .filter(|c| {
                                    c.status == SessionCommandStatus::Pending
                                        && c.issued_by == self.inner.config.device_id
                                })
                                .collect();
                        }
                    }
                    SessionDoc::init(chat_id)?
                }
                None => {
                    let doc = SessionDoc::init(chat_id)?;
                    if let Ok(snapshot) = doc.export_snapshot() {
                        let _ = self.inner.store.save_snapshot_with_cursor(
                            chat_id,
                            &snapshot,
                            0,
                            crate::chat2_host::CHAT2_DOC_EPOCH,
                        );
                    }
                    doc
                }
            }
        } else {
            match stored {
                Some((bytes, _, _)) => {
                    snapshot_len = bytes.len();
                    let raw = loro::LoroDoc::new();
                    raw.import(&bytes)
                        .map_err(|e| EngineError::Other(format!("snapshot import failed: {e}")))?;
                    SessionDoc::from_doc(raw)
                }
                None => SessionDoc::init(chat_id)?,
            }
        };
        let mut parked_retirement: Option<(String, i64)> = None;
        if room_gen >= 2 {
            for (_, bytes) in self.inner.store.pending_chat_updates(chat_id)? {
                doc.import(&bytes)
                    .map_err(|e| EngineError::Other(e.to_string()))?;
            }
            let (received, _) = self.inner.store.pending_chat_inbox(chat_id)?;
            for bytes in received {
                if let Err(err) = doc.import(&bytes) {
                    tracing::warn!(chat = %chat_id, error = %err, "chat relay: couldn't replay a kept update");
                }
            }
            let parked_key = crate::chat2_host::parked_inbox(chat_id);
            let (parked, newest) = self.inner.store.pending_chat_inbox(&parked_key)?;
            if !parked.is_empty() {
                let mut waiting = false;
                for bytes in &parked {
                    match doc.import(bytes) {
                        Ok(status) => waiting |= status.pending.is_some(),
                        Err(err) => tracing::warn!(chat = %chat_id, error = %err, "chat relay: couldn't replay a parked update"),
                    }
                }
                if !waiting {
                    parked_retirement = Some((parked_key, newest));
                }
            }
        }
        let doc = Arc::new(doc);
        let persistence = (room_gen >= 2 && !deferred_adoption).then(|| {
            crate::chat_persistence::ChatPersistence::new(
                &doc,
                self.inner.store.clone(),
                chat_id.to_string(),
                chat2_cursor,
            )
        });
        if let Some((parked_key, newest)) = parked_retirement {
            match &persistence {
                Some(persistence) => {
                    persistence.dirty(true);
                    persistence.flush_sync();
                    if persistence.is_clean() {
                        self.inner.store.retire_chat_inbox(&parked_key, newest)?;
                    }
                }
                None => tracing::info!(chat = %chat_id, "parked updates replayed; kept until a chat2 save holds them"),
            }
        }
        let changed_persistence = persistence.clone();

        let (changed_tx, changed_rx) = watch::channel(0u64);
        let (messages_tx, _) = watch::channel(TranscriptSnapshot::default());
        let transcript_history = Arc::new(Mutex::new(
            crate::transcript_history::TranscriptHistory::default(),
        ));
        let history = transcript_history.clone();
        let watched = messages_tx.clone();
        let weak_doc = Arc::downgrade(&doc);
        let sub = doc.doc().subscribe_root(Arc::new(move |diff| {
            if watched.receiver_count() > 0 {
                if let Some(doc) = weak_doc.upgrade() {
                    lock(&history).observe(doc.doc(), &diff);
                }
            } else {
                *lock(&history) = Default::default();
            }
            if let Some(persistence) = &changed_persistence {
                persistence.dirty(false);
            }
            changed_tx.send_modify(|v| *v = v.wrapping_add(1));
        }));
        let initial_queue = doc.read_queue().unwrap_or_default();
        let recovered_queue_pending = !initial_queue.is_empty();
        let (queue_tx, _) = watch::channel(initial_queue);

        doc.set_keep_read_cache(false);
        let handle = Arc::new(ChatDocHandle {
            chat_id: chat_id.to_string(),
            device_id: self.inner.config.device_id.clone(),
            doc: doc.clone(),
            sync_kick: self.inner.sync_kick.clone(),
            unwatch_waiter: Arc::new(AtomicBool::new(false)),
            unwatch_cancel: CancellationToken::new(),
            runtime: tokio::runtime::Handle::try_current().ok(),
            messages_tx,
            transcript_import: Mutex::default(),
            transcript_history,
            queue_tx,
            changes: changed_rx.clone(),
            drain_lock: tokio::sync::Mutex::new(()),
            command_drain_lock: tokio::sync::Mutex::new(()),
            steered_rows: Mutex::new(Vec::new()),
            held_sends: Mutex::new(HashMap::new()),
            stopped_by: Mutex::new(None),
            queue_paused: AtomicBool::new(recovered_queue_pending),
            queue_frozen_by_recovery: AtomicBool::new(recovered_queue_pending),
            mirror_dirty: AtomicBool::new(true),
            last_access: AtomicI64::new(now_ms()),
            last_focus: AtomicU64::new(0),
            sync_focus_served: AtomicU64::new(0),
            snapshot_bytes: AtomicUsize::new(snapshot_len),
            room_gen,
            retired: AtomicBool::new(false),
            checkpointing: Arc::new(AtomicBool::new(false)),
            chat2: Mutex::new(None),
            chat2_attached: Arc::new(tokio::sync::Notify::new()),
            desired_presence: Mutex::new(None),
            sync_started: AtomicBool::new(false),
            sync_requested: AtomicBool::new(false),
            sync_background: AtomicBool::new(false),
            sync_last_started: AtomicI64::new(0),
            sync_wait_since: AtomicI64::new(0),
            sync_service_until: AtomicI64::new(0),
            sync_wake_version: AtomicI64::new(0),
            sync_wake_ticket: AtomicU64::new(0),
            wake_durable_mark: AtomicU64::new(0),
            sync_cancel: Mutex::new(CancellationToken::new()),
            writers: Arc::new(AtomicUsize::new(0)),
            persistence,
            chat2_pending_local: Mutex::new(Vec::new()),
            relay_import_publish: Mutex::new(RelayImportPublishState::default()),
            publication_failed: AtomicBool::new(false),
            checkpoint_barrier: AtomicBool::new(
                self.inner.config.edge.is_some()
                    && room_gen >= 2
                    && self
                        .inner
                        .store
                        .has_rejected_chat_updates(chat_id)
                        .unwrap_or(false),
            ),
            checkpoint_barrier_lock: Mutex::new(()),
            barrier_wake: Arc::new(tokio::sync::Notify::new()),
            checkpoint_too_large_vv: Mutex::new(None),
            chat2_local_sub: Mutex::new(None),
            relay: Mutex::new(None),
            reopen: Mutex::new(ReopenRefresh::default()),
            sync_caught_up_logged: AtomicBool::new(false),
            command_authors: Mutex::new(HashMap::new()),
            queued_authors: Mutex::new(HashMap::new()),
            _sub: sub,
        });
        self.arm_existing_queue_edit_expiries(&handle);

        if self.inner.config.edge.is_some() {
            let read_only = self.is_read_only(chat_id);
            if room_gen >= 2 {
                if !read_only && !self.inner.store.chat_outbox_initialized(chat_id)? {
                    match crate::chat2_host::publication_updates(doc.doc())
                        .map_err(EngineError::Other)?
                    {
                        crate::chat2_host::CappedExport::Chunks(updates) => {
                            self.inner.store.initialize_chat_outbox(chat_id, &updates)?;
                        }
                        crate::chat2_host::CappedExport::NeedsCheckpoint { blob } => {
                            tracing::warn!(
                                chat = %chat_id,
                                bytes = blob.len(),
                                "chat2: initial publication contains indivisible oversized op; scheduling checkpoint recovery"
                            );
                            self.inner
                                .store
                                .initialize_chat_outbox_rejected(chat_id, &blob)?;
                            handle.note_checkpoint_barrier();
                        }
                    }
                }
                let weak_push = Arc::downgrade(&handle);
                let weak_host = self.downgrade();
                let publication_store = self.inner.store.clone();
                let own_order = Mutex::new(crate::chat2_host::OwnOpsOrder::new(doc.doc()));
                let sub = doc
                    .doc()
                    .subscribe_local_update(Box::new(move |bytes: &Vec<u8>| {
                        if let Some(handle) = weak_push.upgrade() {
                            if weak_host
                                .upgrade()
                                .is_some_and(|host| host.is_read_only(&handle.chat_id))
                            {
                                return true;
                            }
                            handle.wake_checkpoint_if_parked_for_size();
                            let exported = {
                                let mut order = lock(&own_order);
                                let exported = order.order(handle.doc.doc(), bytes);
                                let mut state = lock(&handle.relay_import_publish);
                                if state.in_flight > 0 {
                                    state.deferred.push(exported);
                                    return true;
                                }
                                exported
                            };
                            handle.publish_local_export(&publication_store, exported);
                        }
                        true
                    }));
                *lock(&handle.chat2_local_sub) = Some(sub);
                for command in &requeue_commands {
                    let _ = doc.queue_command(command);
                }
            }
        }
        lock(&self.inner.handles).insert(chat_id.to_string(), handle.clone());
        drop(opening);
        self.kick_sync();
        self.spawn_worker(chat_task(self.clone(), Arc::downgrade(&handle), changed_rx));
        self.evict_over_budget();
        Ok(handle)
    }

    pub fn enqueue_wakeup(&self, chat_id: &str) -> Result<(), EngineError> {
        self.inner
            .store
            .schedule_sync_job(chat_id, if chat_id == "*" { "reconcile" } else { "wake" })?;
        Ok(())
    }

    pub fn activate_sync(&self, handle: &Arc<ChatDocHandle>) {
        handle.sync_background.store(false, Ordering::Release);
        if !handle.sync_started.load(Ordering::Acquire) {
            let _ = handle.sync_wait_since.compare_exchange(
                0,
                now_ms(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        if self.inner.config.edge.is_some() && !self.inner.edge_disconnected.load(Ordering::Acquire)
        {
            handle.sync_requested.store(true, Ordering::Release);
            self.kick_sync();
        }
    }

    pub(crate) fn kick_sync(&self) {
        self.inner.sync_kick.notify_one();
    }

    fn prepare_sync_admission(
        &self,
        handle: &ChatDocHandle,
        wake_version: Option<i64>,
    ) -> Result<Option<SyncAdmission>, EngineError> {
        if handle.room_gen >= 2 {
            return Ok(Some(SyncAdmission::Join));
        }
        let row = match self.workspace() {
            Some(workspace) => workspace.chat(&handle.chat_id)?,
            None => None,
        };
        match row {
            None => Ok(Some(SyncAdmission::Seed)),
            Some(row) if row.device_id == self.inner.config.device_id => {
                Ok(Some(SyncAdmission::Seed))
            }
            Some(row) if row.room_gen.unwrap_or(1) < 2 => {
                if let Some(version) = wake_version {
                    self.inner
                        .store
                        .complete_sync_job(&handle.chat_id, "wake", version)?;
                }
                handle.sync_requested.store(false, Ordering::Release);
                Ok(None)
            }
            Some(_) => Ok(None),
        }
    }

    fn prepare_stored_sync_admission(
        &self,
        chat_id: &str,
        wake_version: Option<i64>,
    ) -> Result<Option<SyncAdmission>, EngineError> {
        if self.workspace().is_some_and(|ws| ws.chat_deleted(chat_id)) {
            if let Some(version) = wake_version {
                let _ = self.inner.store.complete_sync_job(chat_id, "wake", version);
            }
            return Ok(None);
        }
        if self.inner.store.snapshot_epoch(chat_id)? >= crate::chat2_host::CHAT2_DOC_EPOCH {
            return Ok(Some(SyncAdmission::Join));
        }
        let row = match self.workspace() {
            Some(ws) => ws.chat(chat_id)?,
            None => None,
        };
        match row {
            None => Ok(Some(SyncAdmission::Join)),
            Some(row) if row.room_gen.unwrap_or(1) >= 2 => Ok(Some(SyncAdmission::Join)),
            Some(row) if row.device_id == self.inner.config.device_id => {
                Ok(Some(SyncAdmission::Seed))
            }
            Some(_) => {
                if let Some(version) = wake_version {
                    self.inner
                        .store
                        .complete_sync_job(chat_id, "wake", version)?;
                }
                Ok(None)
            }
        }
    }

    fn spawn_sync_scheduler(&self) {
        let weak = Arc::downgrade(&self.inner);
        let kick = self.inner.sync_kick.clone();
        let mut jobs = self.inner.store.watch_sync_jobs();
        let mut outbox = self.inner.store.watch_outbox();
        let mut socket_contention = cielon_sync::budget::shared().watch_socket_contention();
        self.spawn_worker(async move {
            use futures::{StreamExt, stream::FuturesUnordered};
            let mut registry_chats: Option<watch::Receiver<Vec<cielon_proto::Chat>>> = None;
            let mut registry_synced: Option<watch::Receiver<bool>> = None;
            let mut busy = true;
            let mut last_pass: Option<tokio::time::Instant> = None;
            let mut turn = 0u64;
            let mut disk_cursor = String::new();
            let mut handoff: Option<(String, bool)> = None;
            let mut contention_since = None;
            let mut stopping = FuturesUnordered::<tokio::task::JoinHandle<String>>::new();
            let mut stopping_ids = HashSet::new();
            loop {
                if let Some(last) = last_pass {
                    tokio::select! {
                        _ = tokio::time::sleep_until(last + SYNC_PASS_SPACING), if busy => {}
                        _ = kick.notified() => {}
                        Ok(()) = jobs.changed() => {}
                        Ok(()) = outbox.changed() => {
                            let Some(inner) = weak.upgrade() else { return };
                            let changed = inner.store.take_outbox_changes();
                            let handles = lock(&inner.handles);
                            let own = changed.iter().all(|id| {
                                !stopping_ids.contains(id)
                                    && handles.get(id).is_some_and(|h| {
                                        h.sync_started.load(Ordering::Acquire)
                                            && !h.publication_failed.load(Ordering::Acquire)
                                    })
                            });
                            drop(handles);
                            if own && !busy {
                                continue;
                            }
                        }
                        Ok(()) = socket_contention.changed() => {}
                        Some(Ok(())) = changed(&mut registry_chats) => {}
                        Some(Ok(())) = changed(&mut registry_synced) => {}
                        Some(result) = stopping.next(), if !stopping.is_empty() => {
                            match result {
                                Ok(id) => { stopping_ids.remove(&id); }
                                Err(error) => tracing::error!(%error, "chat sync teardown failed"),
                            }
                            busy = true;
                            continue;
                        }
                    }
                    tokio::time::sleep_until(last + SYNC_PASS_SPACING).await;
                }
                last_pass = Some(tokio::time::Instant::now());
                jobs.borrow_and_update();
                outbox.borrow_and_update();
                if let Some(inner) = weak.upgrade() {
                    inner.store.take_outbox_changes();
                }
                socket_contention.borrow_and_update();
                let Some(inner) = weak.upgrade() else { return };
                let host = Self { inner };
                #[cfg(test)]
                host.inner.scheduler_passes.fetch_add(1, Ordering::Relaxed);
                if let Some(ws) = host.workspace() {
                    if registry_chats.is_none() {
                        registry_chats = Some(ws.watch_chats());
                        registry_synced = Some(ws.watch_registry_synced());
                    }
                }
                for rx in [&mut registry_chats].into_iter().flatten() {
                    rx.borrow_and_update();
                }
                for rx in [&mut registry_synced].into_iter().flatten() {
                    rx.borrow_and_update();
                }
                busy = host.evict_over_budget_async().await;
                if host.inner.edge_disconnected.load(Ordering::Acquire) {
                    continue;
                }
                let Some(edge) = host.inner.config.edge.clone() else {
                    continue;
                };
                if let Some(ws) = host.workspace() {
                    if ws.sync_status().is_some_and(|s| s.synced) {
                        let progress = host.inner.store.reconciliation_progress();
                        busy |= !matches!(progress, Ok(None));
                        if let Ok(Some((version, cursor))) = progress
                        {
                            let mut ids: Vec<_> = ws
                                .watch_chats()
                                .borrow()
                                .iter()
                                .filter(|c| {
                                    c.device_id == host.inner.config.device_id && c.id > cursor
                                })
                                .map(|c| c.id.clone())
                                .collect();
                            ids.sort();
                            ids.truncate(32);
                            let _ = host.inner.store.reconcile_page(version, &ids);
                        }
                    }
                }
                let handles: Vec<_> = lock(&host.inner.handles).values().cloned().collect();
                for handle in &handles {
                    if !handle.publication_failed.load(Ordering::Acquire) {
                        continue;
                    }
                    let client_guard = lock(&handle.chat2);
                    let relay_state = lock(&handle.relay).clone();
                    handle.flush_pending_local_with_client(
                        &host.inner.store,
                        client_guard.as_ref(),
                        relay_state.as_ref(),
                    );
                }

                let durable = match host.inner.store.pending_sync_docs(&disk_cursor, 4) {
                    Ok(page) => page,
                    Err(error) => {
                        tracing::warn!(%error, "durable sync discovery deferred");
                        busy = true;
                        Vec::new()
                    }
                };
                let durable_more = durable.len() == 4;
                busy |= durable_more;
                if durable.is_empty() {
                    disk_cursor.clear();
                }
                let disk_healthy = !handles.iter()
                    .any(|h| h.publication_failed.load(Ordering::Acquire));
                let mut candidates: Vec<_> = handles.iter()
                    .filter(|h| h.sync_requested.load(Ordering::Acquire)
                        && !h.sync_started.load(Ordering::Acquire)
                        && !stopping_ids.contains(&h.chat_id))
                    .map(|h| (h.chat_id.clone(), Some(h.clone()))).collect();
                if disk_healthy {
                    for id in durable {
                        disk_cursor = id.clone();
                        if candidates.iter().any(|(chat, _)| chat == &id)
                            || stopping_ids.contains(&id)
                            || handles.iter().any(|h| h.chat_id == id && h.sync_started.load(Ordering::Acquire))
                        {
                            continue;
                        }
                        candidates.push((id, None));
                    }
                }
                if !durable_more {
                    disk_cursor.clear();
                }
                if let Some((id, _)) = &handoff {
                    if !candidates.iter().any(|(chat, _)| chat == id) {
                        candidates.push((id.clone(), handles.iter().find(|h| &h.chat_id == id).cloned()));
                    }
                }
                let mut waiting = Vec::new();
                for (id, handle) in candidates {
                    let wake_version = match host.inner.store.sync_job_version(&id, "wake") {
                        Ok(version) => version,
                        Err(error) => {
                            tracing::warn!(chat = %id, %error, "sync admission deferred: wake read failed");
                            busy = true;
                            continue;
                        }
                    };
                    let admission = match &handle {
                        Some(h) => host.prepare_sync_admission(h, wake_version),
                        None => host.prepare_stored_sync_admission(&id, wake_version),
                    };
                    match admission {
                        Ok(Some(_)) => waiting.push((id, handle, wake_version)),
                        Ok(None) => {},
                        Err(error) => {
                            tracing::warn!(chat = %id, %error, "sync admission eligibility deferred");
                            busy = true;
                        }
                    }
                }
                if handoff.as_ref().is_some_and(|(id, _)| !waiting.iter().any(|(chat, _, _)| chat == id)) {
                    handoff = None;
                }
                let mut unsettled = false;
                for handle in &handles {
                    if !handle.sync_started.load(Ordering::Acquire)
                        || stopping_ids.contains(&handle.chat_id)
                    {
                        continue;
                    }
                    handle.sync_focus_served.fetch_max(handle.last_focus.load(Ordering::Acquire), Ordering::AcqRel);
                    unsettled |= host.serve_reopen(handle);
                    let mut captured = handle.sync_wake_version.load(Ordering::Acquire);
                    let pending_wake = host
                        .inner
                        .store
                        .sync_job_version(&handle.chat_id, "wake")
                        .ok()
                        .flatten();
                    if let Some(version) = pending_wake.filter(|v| *v != captured) {
                        if let Some(client) = lock(&handle.chat2).as_ref() {
                            let ticket = client.request_catch_up();
                            handle.sync_wake_ticket.store(ticket, Ordering::Release);
                            handle.sync_wake_version.store(version, Ordering::Release);
                            handle.wake_durable_mark.store(0, Ordering::Release);
                            captured = version;
                        }
                    }
                    let wake_read_complete = captured != 0
                        && pending_wake == Some(captured)
                        && lock(&handle.chat2).as_ref().is_some_and(|c|
                            c.catch_up_completed(handle.sync_wake_ticket.load(Ordering::Acquire)));
                    if wake_read_complete && host.wakeup_is_durable(handle)
                    {
                        let _ =
                            host.inner
                                .store
                                .complete_sync_job(&handle.chat_id, "wake", captured);
                    }
                    let caught_up = lock(&handle.chat2).as_ref().is_some_and(|c| c.caught_up());
                    if caught_up && !handle.sync_caught_up_logged.swap(true, Ordering::AcqRel) {
                        tracing::info!(chat = %handle.chat_id,
                            elapsed_ms = now_ms() - handle.sync_last_started.load(Ordering::Acquire),
                            "chat2 client caught up");
                    }
                    let idle = caught_up
                        && !handle.sync_protected()
                        && handle.relay_lets_socket_close()
                        && (now_ms() - handle.last_access.load(Ordering::Relaxed) >= SYNC_IDLE_MS
                            || (handle.sync_background.load(Ordering::Acquire) && caught_up))
                        && !host
                            .inner
                            .store
                            .has_pending_chat_updates(&handle.chat_id)
                            .unwrap_or(true);
                    if idle {
                        handle.sync_requested.store(false, Ordering::Release);
                        stopping_ids.insert(handle.chat_id.clone());
                        stopping.push(host.inner.tasks.spawn(host.stop_sync_owned(handle.clone())));
                    } else if !(caught_up && pending_wake.is_none() && handle.sync_protected()) {
                        unsettled = true;
                    }
                }
                let running = handles.iter().filter(|h|
                    h.sync_started.load(Ordering::Acquire) || stopping_ids.contains(&h.chat_id)
                ).count();
                let available = ACTIVE_SYNC_CAP.saturating_sub(running);
                let now = now_ms();
                let contended = available == 0 && !waiting.is_empty();
                let budget = cielon_sync::budget::shared().stats();
                let global_contended = !budget.resource_paused && budget.sockets >= budget.socket_limit && budget.socket_waiting > 0;
                busy |= global_contended
                    || (budget.resource_paused
                        && budget.sockets >= budget.socket_limit
                        && budget.socket_waiting > 0);
                if available > 0 && waiting.is_empty() {
                    contention_since = None;
                }
                let since = if !waiting.is_empty() { *contention_since.get_or_insert(now) } else { now };
                for (_, h, _) in &waiting {
                    if let Some(h) = h {
                        let _ = h.sync_wait_since.compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire);
                    }
                }
                let newest_focus = waiting.iter().filter_map(|(id, h, _)| {
                    let h = h.as_ref()?;
                    let focus = h.last_focus.load(Ordering::Acquire);
                    (focus > h.sync_focus_served.load(Ordering::Acquire)).then(|| (focus, id.clone()))
                }).max();
                let oldest_waiter = waiting.iter().filter(|(_, h, _)| {
                    now - h.as_ref().map_or(since, |h| h.sync_wait_since.load(Ordering::Acquire)) >= SYNC_QUANTUM_MS
                }).min_by_key(|(id, h, _)| (
                    h.as_ref().map_or(0, |h| h.sync_last_started.load(Ordering::Acquire)), id.clone(),
                ));
                let fair = oldest_waiter.is_some() && (newest_focus.is_none() || (turn + 1) % 4 == 0);
                let winner = if fair {
                    oldest_waiter.map(|(id, _, _)| id.clone())
                } else {
                    newest_focus.as_ref().map(|(_, id)| id.clone())
                };
                let latest_focus = handles.iter().map(|h| h.last_focus.load(Ordering::Acquire)).max().unwrap_or(0);
                if disk_healthy && (contended || global_contended) && handoff.is_none() && stopping_ids.is_empty() {
                    let mut victims = Vec::new();
                    for h in &handles {
                        if !h.sync_started.load(Ordering::Acquire)
                            || h.sync_service_until.load(Ordering::Acquire) > now {
                            continue;
                        }
                        let protected = h.sync_protected();
                        let focus = h.last_focus.load(Ordering::Acquire);
                        let caught_up = lock(&h.chat2).as_ref().is_some_and(|c| c.caught_up());
                        if !contended && !caught_up { continue; }
                        let pending = host.inner.store.has_pending_chat_updates(&h.chat_id).unwrap_or(true);
                        let age = now - h.sync_last_started.load(Ordering::Acquire);
                        let service_complete = (caught_up && age >= SYNC_QUANTUM_MS) || age >= SYNC_CATCH_UP_QUANTUM_MS;
                        let eligible = if !protected {
                            (caught_up && !pending) || service_complete
                        } else if fair || !contended {
                            service_complete && (focus == 0 || focus != latest_focus || running == 1)
                        } else {
                            newest_focus.as_ref().is_some_and(|(newest, _)| *newest > focus)
                        };
                        if eligible {
                            victims.push((protected, h.writers.load(Ordering::Acquire) > 0, focus,
                                h.sync_last_started.load(Ordering::Acquire), h.clone(), caught_up, pending));
                        }
                    }
                    victims.sort_by_key(|(protected, writer, focus, started, h, _, _)|
                        (*protected, *writer, *focus, *started, h.chat_id.clone()));
                    if let Some((protected, _, _, _, handle, caught_up, pending)) = victims.into_iter().next() {
                        let unfinished = protected || !caught_up || pending
                            || host.inner.store.sync_job_version(&handle.chat_id, "wake").map_or(true, |v| v.is_some());
                        handle.sync_requested.store(unfinished, Ordering::Release);
                        handle.sync_wait_since.store(now, Ordering::Release);
                        handoff = winner.map(|id| (id, fair));
                        stopping_ids.insert(handle.chat_id.clone());
                        stopping.push(host.inner.tasks.spawn(host.stop_sync_owned(handle)));
                    }
                }
                let admission_limit = if disk_healthy {
                    available.min(SYNC_ADMISSION_BATCH)
                } else {
                    0
                };
                let mut admitted = 0;
                while admitted < admission_limit && !waiting.is_empty() {
                    turn += 1;
                    waiting.sort_by_key(|(id, h, _)| {
                        let protected = h.as_ref().is_some_and(|h| h.sync_protected());
                        let focus = h.as_ref().map_or(0, |h| {
                            let focus = h.last_focus.load(Ordering::Acquire);
                            if focus > h.sync_focus_served.load(Ordering::Acquire) { focus } else { 0 }
                        });
                        (
                            handoff.as_ref().map(|(chat, _)| chat) != Some(id),
                            if turn % 4 == 0 { protected } else { !protected },
                            std::cmp::Reverse(if turn % 4 == 0 { 0 } else { focus }),
                            h.as_ref().map_or(0, |h| h.sync_last_started.load(Ordering::Acquire)),
                            id.clone(),
                        )
                    });
                    let (id, cached, wake_version) = waiting.remove(0);
                    let handle = match cached {
                        Some(h) => h,
                        None => match host.open_local_async(&id).await {
                            Ok(h) => {
                                h.sync_background.store(true, Ordering::Release);
                                h.sync_requested.store(true, Ordering::Release);
                                h
                            }
                            Err(error) => {
                                tracing::warn!(chat = %id, %error, "durable sync work deferred");
                                busy = true;
                                continue;
                            }
                        },
                    };
                    let action = match host.prepare_sync_admission(&handle, wake_version) {
                        Ok(Some(action)) => action,
                        Ok(None) => continue,
                        Err(error) => {
                            tracing::warn!(chat = %id, %error, "sync admission recheck failed");
                            busy = true;
                            continue;
                        }
                    };
                    if handle.sync_started.swap(true, Ordering::AcqRel) {
                        continue;
                    }
                    admitted += 1;
                    let fair_turn = handoff.as_ref().is_some_and(|(chat, fair)| chat == &id && *fair);
                    if handoff.as_ref().is_some_and(|(chat, _)| chat == &id) {
                        handoff = None;
                    }
                    handle.sync_wait_since.store(0, Ordering::Release);
                    handle.sync_service_until.store(if fair_turn { now_ms() + SYNC_QUANTUM_MS } else { 0 }, Ordering::Release);
                    handle.sync_focus_served.fetch_max(handle.last_focus.load(Ordering::Acquire), Ordering::AcqRel);
                    handle.sync_last_started.store(now_ms(), Ordering::Release);
                    handle.sync_wake_version.store(wake_version.unwrap_or(0), Ordering::Release);
                    handle.wake_durable_mark.store(0, Ordering::Release);
                    handle.sync_wake_ticket.store(0, Ordering::Release);
                    handle.sync_caught_up_logged.store(false, Ordering::Release);
                    *lock(&handle.reopen) = ReopenRefresh { asked_at: now_ms(), ..Default::default() };
                    match action {
                        SyncAdmission::Join => {
                            let cursor = handle.persistence.as_ref().map_or(0, |p| p.cursor());
                            host.spawn_chat2_join(edge.clone(), &handle, cursor);
                        }
                        SyncAdmission::Seed => {
                            host.spawn_chat2_seed_when_quiet(edge.clone(), &handle.chat_id, &handle);
                        }
                    }
                }
                busy |= !waiting.is_empty()
                    || admitted > 0
                    || handoff.is_some()
                    || !stopping.is_empty()
                    || unsettled
                    || handles.iter().any(|h| h.publication_failed.load(Ordering::Acquire));
                drop(waiting);
                busy |= host.evict_over_budget_async().await;
            }
        });
    }

    fn stop_sync_owned(
        &self,
        handle: Arc<ChatDocHandle>,
    ) -> impl std::future::Future<Output = String> + Send + 'static {
        let host = self.clone();
        async move {
            host.stop_sync(&handle).await;
            handle.chat_id.clone()
        }
    }

    async fn stop_sync(&self, handle: &ChatDocHandle) {
        lock(&handle.sync_cancel).cancel();
        let client = lock(&handle.chat2).take();
        if let Some(client) = client {
            client.shutdown().await;
        }
        handle.sync_started.store(false, Ordering::Release);
    }

    fn wakeup_is_durable(&self, handle: &ChatDocHandle) -> bool {
        #[cfg(test)]
        self.inner.wake_checks.fetch_add(1, Ordering::Relaxed);
        if handle.publication_failed.load(Ordering::Acquire) {
            return false;
        }
        if self.is_host(&handle.chat_id) {
            let Ok(commands) = handle.doc.read_commands() else {
                return false;
            };
            if commands.iter().any(|c| {
                c.status == SessionCommandStatus::Pending
                    && !self.inner.store.is_processed(&c.id).unwrap_or(false)
            }) {
                return false;
            }
        }
        let Some(persistence) = handle.persistence.as_ref() else {
            self.save_snapshot(handle);
            return false;
        };
        let mut mark = handle.wake_durable_mark.load(Ordering::Acquire);
        if mark == 0 {
            mark = persistence.generation() + 1;
            handle.wake_durable_mark.store(mark, Ordering::Release);
            persistence.request_flush();
        }
        persistence.saved_generation() + 1 >= mark
    }

    fn spawn_sync_worker(
        &self,
        cancel: CancellationToken,
        fut: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        self.spawn_worker(async move {
            tokio::select! { _ = cancel.cancelled() => {}, _ = fut => {} }
        });
    }

    fn spawn_chat2_join(&self, edge: EdgeConfig, handle: &Arc<ChatDocHandle>, cursor: u64) {
        let cancel = CancellationToken::new();
        *lock(&handle.sync_cancel) = cancel.clone();
        let priority = if handle.sync_background.load(Ordering::Acquire) {
            cielon_sync::budget::Priority::Background
        } else {
            cielon_sync::budget::Priority::Interactive
        };
        let chat = handle.chat_id.clone();
        let doc = handle.doc.clone();
        let store = self.inner.store.clone();
        let http = self.inner.http.clone();
        let device = self.inner.config.device_id.clone();
        let weak = Arc::downgrade(handle);
        let host = self.clone();
        let mut token_changes = edge.token_changes();
        self.spawn_sync_worker(cancel.clone(), async move {
            let sink = Arc::new(crate::chat2_host::EngineChatSink::for_handle(
                &doc,
                store,
                chat.clone(),
                weak.clone(),
            ));
            drop(doc);
            let fetcher = Arc::new(crate::chat2_host::EdgeCheckpointFetcher::new(
                http,
                edge.clone(),
                chat.clone(),
            ).with_priority(priority));
            let remote_host = host.remote_host_for(&chat);
            let url = edge.room_url_with_host(format!("/chat2/{chat}/ws"), remote_host.clone());
            let relay_state = relay::relay_layer_enabled()
                .then(|| host.relay_state_for(&weak, &device, sink.clone()))
                .flatten();
            let relay = relay_state.as_ref().map(|state| state.relay.clone());
            let mut wake = cielon_sync::wake::subscribe();
            let mut online = cielon_sync::wake::subscribe_online();
            let mut backoff = crate::workspace_host::JOIN_RETRY_BASE;
            loop {
                if weak.upgrade().is_none() {
                    return;
                }
                let transport = Arc::new(crate::chat2_host::EdgeChatTransport::new(
                    host.inner.http.clone(),
                    edge.clone(),
                    chat.clone(),
                    device.clone(),
                ).with_host_device(remote_host.clone()).with_priority(priority).with_relay(relay.is_some()));
                let read_only = host.is_read_only(&chat);
                let dial = tokio::time::timeout(
                    std::time::Duration::from_secs(60),
                    cielon_sync::ChatClient::connect_via_relay_with_options(
                        url.clone(),
                        sink.clone(),
                        fetcher.clone(),
                        &device,
                        cursor,
                        transport,
                        relay.clone(),
                        read_only,
                    ),
                )
                .await;
                match dial {
                    Ok(Ok(client)) => {
                        if matches!(edge.bearer().await, Err(cielon_rpc::TokenError::SignedOut)) {
                            return;
                        }
                        let Some(handle) = weak.upgrade() else {
                            return;
                        };
                        let mut events = client.events();
                        let mut lifecycle_events = client.events();
                        let initial_client_read_only = {
                            let mut client_slot = lock(&handle.chat2);
                            if host.inner.edge_disconnected.load(Ordering::Acquire) || cancel.is_cancelled() { return; }
                            client.set_control_grant_writable(host.has_active_control_grant(&chat));
                            let desired = lock(&handle.desired_presence).clone();
                            if let Some((desired_state, desired_vp, desired_door)) = desired {
                                let announce_state = if desired_state == cielon_proto::PresenceState::Typing {
                                    cielon_proto::PresenceState::Viewing
                                } else {
                                    desired_state
                                };
                                client.send_presence_update_with_door(
                                    announce_state,
                                    desired_vp.map(Some),
                                    None,
                                    Some(desired_door.unwrap_or(false)),
                                );
                            }
                            let ro = client.is_read_only();
                            *client_slot = Some(client);
                            let client_ref = client_slot.as_ref().unwrap();
                            handle.chat2_attached.notify_waiters();
                            let promoted_oversized = handle.release_checkpoint_barrier_with_client(
                                &host.inner.store,
                                Some(client_ref),
                                relay_state.as_ref(),
                            );
                            handle.flush_pending_local_with_client(
                                &host.inner.store,
                                Some(client_ref),
                                relay_state.as_ref(),
                            );
                            if !promoted_oversized && handle.has_checkpoint_barrier() {
                                if let Some(state) = &relay_state {
                                    state.publish_oversized_local(&[]);
                                }
                                if !handle.checkpoint_parked_for_size() {
                                    client_ref.notify_checkpoint_needed();
                                }
                            }
                            ro
                        };
                        host.set_chat2_read_only_cached(&chat, initial_client_read_only);
                        tracing::info!(chat = %chat, "chat2 client admitted (catch-up pending)");
                        match relay_state.clone() {
                            Some(state) => host.spawn_relay_maintenance(&handle, state, cancel.clone()),
                            None => host.spawn_rollback_heal(&handle, cancel.clone()),
                        }
                        let checkpoint_host = host.clone();
                        let checkpoint_weak = weak.clone();
                        host.spawn_sync_worker(cancel.clone(), async move {
                            loop {
                                let wake = {
                                    let Some(handle) = checkpoint_weak.upgrade() else { return };
                                    if checkpoint_host.inner.edge_disconnected.load(Ordering::Acquire) {
                                        return;
                                    }
                                    if handle.has_checkpoint_barrier()
                                        && !handle.checkpoint_parked_for_size()
                                    {
                                        None
                                    } else {
                                        Some(handle.barrier_wake.clone())
                                    }
                                };
                                if let Some(wake) = wake {
                                    let notified = wake.notified();
                                    tokio::pin!(notified);
                                    notified.as_mut().enable();
                                    let still_parked = checkpoint_weak
                                        .upgrade()
                                        .is_none_or(|h| {
                                            !h.has_checkpoint_barrier()
                                                || h.checkpoint_parked_for_size()
                                        });
                                    if still_parked {
                                        notified.await;
                                        continue;
                                    }
                                }
                                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                                let Some(handle) = checkpoint_weak.upgrade() else { return };
                                if checkpoint_host.inner.edge_disconnected.load(Ordering::Acquire) { return; }
                                if !handle.has_checkpoint_barrier()
                                    || handle.checkpoint_parked_for_size()
                                {
                                    continue;
                                }
                                let known = lock(&handle.chat2).as_ref().is_some_and(|c| c.stats().server_known);
                                if !known {
                                    continue;
                                }
                                if !checkpoint_host
                                    .inner
                                    .store
                                    .has_rejected_chat_updates(&handle.chat_id)
                                    .unwrap_or(false)
                                {
                                    handle.release_checkpoint_barrier(&checkpoint_host.inner.store);
                                    continue;
                                }
                                if checkpoint_host.can_post_checkpoint(&handle, "durable-rejection") {
                                    checkpoint_host.spawn_chat2_checkpoint(&handle, "durable-rejection");
                                } else {
                                    checkpoint_host.poll_host_checkpoint_for_rejection(&handle).await;
                                }
                            }
                        });

                        if host.is_host(&chat) {
                            let host = host.clone();
                            let weak = weak.clone();
                            host.clone().spawn_sync_worker(cancel.clone(), async move {
                                for _ in 0..40u32 {
                                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                                    let Some(handle) = weak.upgrade() else { return };
                                    let known = lock(&handle.chat2)
                                        .as_ref()
                                        .is_some_and(|c| c.stats().server_known);
                                    if known {
                                        break;
                                    }
                                }
                                let Some(handle) = weak.upgrade() else { return };
                                let no_checkpoint = lock(&handle.chat2)
                                    .as_ref()
                                    .is_some_and(|c| c.stats().server_known && c.stats().checkpoint_size == 0);
                                let has_content = handle
                                    .doc
                                    .read_entries()
                                    .map(|e| !e.is_empty())
                                    .unwrap_or(false);
                                let relayed = lock(&handle.relay).is_some()
                                    && host.workspace().and_then(|ws| ws.chat(&handle.chat_id).ok().flatten())
                                        .is_some_and(|chat| chat.room_gen.unwrap_or(1) >= cielon_proto::relay_gen::RELAY_ROOM_GEN);
                                if no_checkpoint && has_content && !relayed {
                                    tracing::info!(chat = %handle.chat_id,
                                        "chat2 room has rows but no checkpoint; posting bootstrap checkpoint");
                                    host.spawn_chat2_checkpoint(&handle, "bootstrap");
                                }
                            });
                        }
                        {
                            let host = host.clone();
                            let weak = weak.clone();
                            let chat = chat.clone();
                            let is_host = host.is_host(&chat);
                            host.clone().spawn_sync_worker(cancel.clone(), async move {
                                use cielon_sync::chat_client::ChatEvent;
                                loop {
                                    match events.recv().await {
                                        Ok(ChatEvent::DriverCommand(author)) => {
                                            if let Some(handle) = weak.upgrade() {
                                                handle.record_command_author(author);
                                            }
                                        }
                                        Ok(ChatEvent::ControlGrantEvent { grant }) => {
                                            if let Some(org) = host.org_sync() {
                                                org.record_control_grant_update(&chat, grant);
                                                if let Some(handle) = weak.upgrade() {
                                                    let writable = host.has_active_control_grant(&chat);
                                                    handle.set_control_grant_writable(writable);
                                                    if let Some(client) = lock(&handle.chat2).as_ref() {
                                                        host.set_chat2_read_only_cached(&chat, client.is_read_only());
                                                    }
                                                }
                                            }
                                        }
                                        Ok(ChatEvent::ControlGrantsSync { grants, .. }) => {
                                            if let Some(org) = host.org_sync() {
                                                for grant in grants {
                                                    org.record_control_grant_update(&chat, grant);
                                                }
                                                if let Some(handle) = weak.upgrade() {
                                                    let writable = host.has_active_control_grant(&chat);
                                                    handle.set_control_grant_writable(writable);
                                                    if let Some(client) = lock(&handle.chat2).as_ref() {
                                                        host.set_chat2_read_only_cached(&chat, client.is_read_only());
                                                    }
                                                }
                                            }
                                        }
                                        Ok(ChatEvent::ServerReset) if is_host => {
                                            let Some(handle) = weak.upgrade() else { return };
                                            tracing::warn!(chat = %chat, "chat2 room reset; posting seed checkpoint");
                                            host.spawn_chat2_checkpoint(&handle, "server-reset");
                                        }
                                        Ok(ChatEvent::PushRejected) => {
                                            let Some(handle) = weak.upgrade() else { return };
                                            let ro = lock(&handle.chat2)
                                                .as_ref()
                                                .is_some_and(cielon_sync::ChatClient::is_read_only);
                                            host.set_chat2_read_only_cached(&chat, ro);
                                            if host.can_post_checkpoint(&handle, "push-rejected") {
                                                tracing::warn!(chat = %chat, "chat2 push rejected; compensating via checkpoint");
                                                host.spawn_chat2_checkpoint(&handle, "push-rejected");
                                            }
                                        }
                                        Ok(_) => {
                                            if let Some(handle) = weak.upgrade()
                                                && let Some(client) = lock(&handle.chat2).as_ref()
                                                && client.connection_state().0
                                                    == cielon_proto::SubscriptionState::Ready
                                            {
                                                let ro = client.is_read_only();
                                                host.set_chat2_read_only_cached(&chat, ro);
                                            }
                                        }
                                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                                    }
                                }
                            });
                        }
                        drop(handle);
                        if token_changes.is_none() {
                            return;
                        }
                        loop {
                            tokio::select! {
                                event = lifecycle_events.recv() => match event {
                                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                                },
                                _ = crate::workspace_host::token_changed(&mut token_changes) => {
                                    if matches!(edge.bearer().await, Err(cielon_rpc::TokenError::SignedOut)) {
                                        if let Some(handle) = weak.upgrade() {
                                            lock(&handle.chat2).take();
                                        }
                                        tracing::info!(chat = %chat,
                                            "chat2 credentials removed; leaving room");
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(chat = %chat, error = %err,
                            backoff_ms = backoff.as_millis() as u64,
                            "chat2 join failed; retrying");
                    }
                    Err(_) => {
                        tracing::warn!(chat = %chat,
                            backoff_ms = backoff.as_millis() as u64,
                            "chat2 join timed out; retrying");
                    }
                }
                while online.try_recv().is_ok() {}
                tokio::select! {
                    _ = tokio::time::sleep(backoff + crate::workspace_host::join_retry_jitter()) => {
                        backoff = (backoff * 2).min(crate::workspace_host::JOIN_RETRY_CAP);
                    }
                    _ = wake.recv() => {
                        backoff = crate::workspace_host::JOIN_RETRY_BASE;
                    }
                    _ = online.recv() => {
                        backoff = crate::workspace_host::JOIN_RETRY_BASE;
                    }
                    _ = crate::workspace_host::token_changed(&mut token_changes) => {
                        backoff = crate::workspace_host::JOIN_RETRY_BASE;
                    }
                }
            }
        });
    }

    fn spawn_chat2_seed_when_quiet(
        &self,
        edge: EdgeConfig,
        chat_id: &str,
        handle: &Arc<ChatDocHandle>,
    ) {
        const TICK: std::time::Duration = std::time::Duration::from_millis(500);
        const QUIET_TICKS: u32 = 4;
        if !lock(&self.inner.seed_waiting).insert(chat_id.to_string()) {
            return;
        }
        let host = self.clone();
        let chat = chat_id.to_string();
        let weak = Arc::downgrade(handle);
        self.spawn_worker(async move {
            async {
                let mut quiet = 0u32;
                let mut last_vv: Option<Vec<u8>> = None;
                loop {
                    tokio::time::sleep(TICK).await;
                    let Some(handle) = weak.upgrade() else { return };
                    if handle.retired.load(Ordering::Relaxed) {
                        return;
                    }
                    let vv = handle.doc.doc().oplog_vv().encode();
                    if last_vv.as_ref() == Some(&vv) {
                        quiet += 1;
                        if quiet >= QUIET_TICKS {
                            let doc = handle.doc.clone();
                            drop(handle);
                            host.spawn_chat2_seed(edge, &chat, doc);
                            return;
                        }
                    } else {
                        quiet = 0;
                        last_vv = Some(vv);
                    }
                }
            }
            .await;
            lock(&host.inner.seed_waiting).remove(&chat);
        });
    }

    fn spawn_chat2_seed(&self, edge: EdgeConfig, chat_id: &str, doc: Arc<SessionDoc>) {
        {
            let mut seeding = lock(&self.inner.seeding);
            if !seeding.insert(chat_id.to_string()) {
                return;
            }
        }
        let host = self.clone();
        let chat = chat_id.to_string();
        self.spawn_worker(async move {
            let outcome = host.seed_chat2(&edge, &chat, doc).await;
            lock(&host.inner.seeding).remove(&chat);
            match outcome {
                Ok(()) => {
                    tracing::info!(chat = %chat, "chat2 seeded; registry flipped to roomGen 2");
                }
                Err(err) => {
                    tracing::warn!(chat = %chat, error = %err,
                        "chat2 seed failed; chat stays on s2 (retries next open)");
                }
            }
        });
    }

    async fn seed_chat2(
        &self,
        edge: &EdgeConfig,
        chat_id: &str,
        doc: Arc<SessionDoc>,
    ) -> Result<(), String> {
        use base64::Engine as _;
        let vv_at_rebuild = doc.doc().oplog_vv().encode();
        let rebuilt = cielon_doc::rebuild::rebuild_thin_doc(&doc).map_err(|e| e.to_string())?;
        drop(doc);
        if !rebuilt.sidecar.is_empty() {
            tracing::info!(chat = %chat_id, payloads = rebuilt.sidecar.len(),
                "chat2 seed: sidecar parked; outputs stay local");
        }
        let snapshot = rebuilt.doc.export_snapshot().map_err(|e| e.to_string())?;
        let frontier = rebuilt.doc.doc().oplog_vv().encode();
        let bearer = edge.bearer().await.map_err(|e| e.to_string())?;
        let url = format!(
            "{}/chat2/{}/checkpoint?seqCovered=0",
            edge.url.trim_end_matches('/'),
            chat_id
        );
        let _permit = cielon_sync::budget::shared()
            .http(cielon_sync::budget::Priority::Background)
            .await
            .map_err(|e| e.to_string())?;
        let res = self
            .inner
            .http
            .post(&url)
            .bearer_auth(&bearer)
            .header(
                "x-chat2-frontier",
                base64::engine::general_purpose::STANDARD.encode(&frontier),
            )
            .body(snapshot.clone())
            .send()
            .await
            .map_err(|e| format!("seed checkpoint POST: {}", describe_http_error(e)))?;
        if !res.status().is_success() {
            return Err(format!("seed checkpoint HTTP {}", res.status()));
        }
        {
            let handles = lock(&self.inner.handles);
            if let Some(handle) = handles.get(chat_id) {
                if self.seed_blocked(handle) {
                    return Err("chat became active mid-seed; aborted before flip".into());
                }
                if handle.doc.doc().oplog_vv().encode() != vv_at_rebuild {
                    return Err("doc advanced mid-seed; aborted before flip".into());
                }
            }
        }
        let rollback_id = format!("{chat_id}.pre-chat2");
        if matches!(self.inner.store.load_snapshot(&rollback_id), Ok(None))
            && let Ok(Some(old)) = self.inner.store.load_snapshot(chat_id)
        {
            let _ = self.inner.store.save_snapshot(&rollback_id, &old);
        }
        self.inner
            .store
            .save_snapshot_with_cursor(chat_id, &snapshot, 0, crate::chat2_host::CHAT2_DOC_EPOCH)
            .map_err(|e| e.to_string())?;
        let flipped = self
            .workspace()
            .ok_or("no workspace host")?
            .set_chat_room_gen(chat_id, 2)
            .map_err(|e| e.to_string())?;
        if !flipped {
            return Err("chat row vanished during seed".into());
        }
        let dropped = {
            let mut handles = lock(&self.inner.handles);
            if let Some(handle) = handles.get(chat_id) {
                handle.retired.store(true, Ordering::Relaxed);
                if Arc::strong_count(&handle.doc) == 1 {
                    handles.remove(chat_id);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        tracing::info!(chat = %chat_id, handle_dropped = dropped, "chat2 seed complete");
        Ok(())
    }

    pub fn spawn_transcript_salvage(&self, journals_dir: std::path::PathBuf) {
        let host = self.clone();
        self.spawn_worker(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let Some(ws) = host.workspace() else { return };
            let chats: Vec<cielon_proto::Chat> = ws.watch_chats().borrow().clone();
            for chat in chats {
                if chat.device_id != host.inner.config.device_id {
                    continue;
                }
                if chat.room_gen.unwrap_or(1) < 2 {
                    continue;
                }
                let journal = journals_dir.join(format!("{}.jsonl", chat.id));
                let journaled = std::fs::metadata(&journal)
                    .map(|m| m.len() > 0)
                    .unwrap_or(false);
                if !journaled {
                    continue;
                }
                if let Err(err) = host.salvage_chat_transcript(&chat.id).await {
                    let _ = host.inner.store.schedule_sync_job(&chat.id, "recovery");
                    tracing::warn!(chat = %chat.id, error = %err, "transcript salvage failed");
                }
            }
            let mut after = String::new();
            let mut jobs_changed = host.inner.store.watch_sync_jobs();
            loop {
                if after.is_empty() {
                    jobs_changed.borrow_and_update();
                    let owed = host
                        .inner
                        .store
                        .pending_sync_jobs("recovery", "", 1)
                        .map_or(true, |jobs| !jobs.is_empty());
                    if !owed {
                        if jobs_changed.changed().await.is_err() {
                            return;
                        }
                        continue;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                let jobs = host
                    .inner
                    .store
                    .pending_sync_jobs("recovery", &after, 1)
                    .unwrap_or_default();
                let Some(chat) = jobs.into_iter().next() else {
                    after.clear();
                    continue;
                };
                after = chat.clone();
                let version = host
                    .inner
                    .store
                    .sync_job_version(&chat, "recovery")
                    .ok()
                    .flatten();
                if host.salvage_chat_transcript(&chat).await.is_ok() {
                    if let Some(version) = version {
                        let _ = host
                            .inner
                            .store
                            .complete_sync_job(&chat, "recovery", version);
                    }
                }
            }
        });
    }

    async fn salvage_chat_transcript(&self, chat_id: &str) -> Result<(), String> {
        let stored = self
            .inner
            .store
            .load_snapshot_with_cursor(chat_id)
            .map_err(|e| e.to_string())?;
        if let Some((bytes, _, epoch)) = &stored {
            if *epoch >= crate::chat2_host::CHAT2_DOC_EPOCH || self.inner.config.edge.is_none() {
                let raw = loro::LoroDoc::new();
                raw.import(bytes).map_err(|e| e.to_string())?;
                for (_, update) in self
                    .inner
                    .store
                    .pending_chat_updates(chat_id)
                    .map_err(|e| e.to_string())?
                {
                    raw.import(&update).map_err(|e| e.to_string())?;
                }
                if !SessionDoc::from_doc(raw)
                    .read_entries()
                    .map_err(|e| e.to_string())?
                    .is_empty()
                {
                    return Ok(());
                }
            }
        }
        let rollback_id = format!("{chat_id}.pre-chat2");
        let source = self
            .inner
            .store
            .load_snapshot(&rollback_id)
            .map_err(|e| e.to_string())?
            .or_else(|| {
                stored
                    .filter(|(_, _, epoch)| *epoch < crate::chat2_host::CHAT2_DOC_EPOCH)
                    .map(|(bytes, _, _)| bytes)
            });
        let Some(bytes) = source else { return Ok(()) };
        let raw = loro::LoroDoc::new();
        raw.import(&bytes).map_err(|e| e.to_string())?;
        let fat = SessionDoc::from_doc(raw);
        let rebuilt = cielon_doc::rebuild::rebuild_thin_doc(&fat).map_err(|e| e.to_string())?;
        let entries = rebuilt.doc.read_entries().map_err(|e| e.to_string())?;
        if entries.is_empty() {
            return Ok(());
        }
        let handle = self.open(chat_id).map_err(|e| e.to_string())?;
        if self.inner.config.edge.is_some() {
            tokio::time::timeout(std::time::Duration::from_secs(90), async {
                loop {
                    if lock(&handle.chat2).as_ref().is_some_and(|c| c.caught_up()) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            })
            .await
            .map_err(|_| "recovery deferred: remote history has not converged".to_string())?;
        }
        if !handle
            .doc()
            .read_entries()
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Ok(());
        }
        if matches!(self.inner.store.load_snapshot(&rollback_id), Ok(None)) {
            let _ = self.inner.store.save_snapshot(&rollback_id, &bytes);
        }
        let _drain = handle.drain_lock.lock().await;
        let _import = lock(&handle.transcript_import);
        if Arc::strong_count(&handle.doc) > 1
            || !handle
                .doc()
                .read_entries()
                .map_err(|e| e.to_string())?
                .is_empty()
        {
            return Err("doc gained entries mid-salvage; aborted".into());
        }
        for entry in &entries {
            handle
                .doc()
                .push_message(entry)
                .map_err(|e| e.to_string())?;
        }
        tracing::info!(chat = %chat_id, entries = entries.len(),
            "transcript salvaged into chat2 lineage");
        Ok(())
    }

    async fn chat2_maintenance(&self, handle: &Arc<ChatDocHandle>) {
        if handle.retired.load(Ordering::Relaxed)
            || self.is_read_only(&handle.chat_id)
            || !self.is_host(&handle.chat_id)
        {
            return;
        }
        if lock(&handle.relay).as_ref().is_some_and(|state| state.relaying()) {
            return;
        }
        let stats = match &*lock(&handle.chat2) {
            Some(client) => client.stats(),
            None => return,
        };
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        let chat_id = handle.chat_id.clone();
        let doc = handle.doc.clone();
        let body = tokio::task::spawn_blocking(move || {
            let tail =
                cielon_doc::materialize_tail(&doc, now_ms(), cielon_doc::TAIL_MESSAGE_COUNT).ok()?;
            serde_json::to_vec(&tail).ok()
        })
        .await
        .ok()
        .flatten();
        if let Some(body) = body {
            let http = self.inner.http.clone();
            let edge_tail = edge.clone();
            let chat = chat_id.clone();
            self.spawn_worker(async move {
                let Ok(bearer) = edge_tail.bearer().await else {
                    return;
                };
                let url = format!(
                    "{}/chat2/{}/tail",
                    edge_tail.url.trim_end_matches('/'),
                    chat
                );
                let Ok(_permit) = cielon_sync::budget::shared()
                    .http(cielon_sync::budget::Priority::Background)
                    .await
                else {
                    return;
                };
                let _ = http
                    .put(&url)
                    .bearer_auth(&bearer)
                    .header("content-type", "application/json")
                    .body(body)
                    .send()
                    .await;
            });
        }
        let snapshot = handle
            .snapshot_bytes
            .load(Ordering::Relaxed)
            .max(handle.persistence.as_ref().map_or(0, |p| p.snapshot_bytes()));
        if !threshold_checkpoint_due(stats.row_bytes, stats.row_count, snapshot as u64) {
            return;
        }
        self.spawn_chat2_checkpoint(handle, "threshold");
    }

    pub(crate) fn can_post_checkpoint(&self, handle: &ChatDocHandle, reason: &str) -> bool {
        if self.is_read_only(&handle.chat_id) || !self.is_host(&handle.chat_id) {
            return false;
        }
        if let Some(workspace) = self.workspace()
            && let Ok(Some(chat)) = workspace.chat(&handle.chat_id)
        {
            return relay::posts_checkpoint(
                reason,
                chat.room_gen.unwrap_or(1),
                true,
            );
        }
        relay::posts_checkpoint(reason, 1, true)
    }

    async fn poll_host_checkpoint_for_rejection(&self, handle: &Arc<ChatDocHandle>) {
        if self.inner.edge_disconnected.load(Ordering::Acquire) {
            return;
        }
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        let relay_state = lock(&handle.relay).clone();
        if let Some(state) = relay_state {
            state.publish_oversized_local(&[]);
        }
        let after = lock(&handle.chat2)
            .as_ref()
            .map_or(0, |client| client.stats().head_seq);
        let Ok(bearer) = edge.bearer().await else {
            return;
        };
        let Some(frontier) = crate::chat2_checkpoint::fetch_chat2_checkpoint_frontier(
            &self.inner.http,
            &edge.url,
            &handle.chat_id,
            &bearer,
            after,
        )
        .await
        else {
            return;
        };
        if let Ok(vv) = loro::VersionVector::decode(&frontier)
            && !vv.is_empty()
        {
            handle.retire_covered_rejections(&self.inner.store, &vv);
        }
    }

    fn spawn_chat2_checkpoint(&self, handle: &Arc<ChatDocHandle>, reason: &'static str) {
        if self.inner.edge_disconnected.load(Ordering::Acquire) {
            return;
        }
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        if !self.can_post_checkpoint(handle, reason) {
            return;
        }
        if matches!(reason, "durable-rejection" | "threshold")
            && handle.checkpoint_parked_for_size()
        {
            return;
        }
        let relay_state = lock(&handle.relay).clone();
        let relay_era = reason.starts_with("relay-")
            || relay_state.as_ref().is_some_and(|state| state.relaying());
        let (stats, client_caught_up) = match &*lock(&handle.chat2) {
            Some(client) => (client.stats(), client.caught_up()),
            None if relay_era => (Default::default(), false),
            None => return,
        };
        let chat_id = handle.chat_id.clone();
        if relay_era
            && let Some(state) = &relay_state
        {
            if !state.caught_up() && client_caught_up && stats.server_known {
                state.mark_caught_up();
            }
            if !state.checkpoint_may_run() || !state.caught_up() || state.refused_as_too_large() {
                return;
            }
        }
        if handle
            .checkpointing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let in_flight = handle.checkpointing.clone();
        let publication_store = self.inner.store.clone();
        let snapshot_doc = handle.doc.clone();
        let at_floor = relay_era;
        let seq_covered = if at_floor { stats.seq_floor } else { stats.cursor };
        let mode_epoch = relay_state.as_ref().map_or(0, |state| state.mode_epoch());
        let http = self.inner.http.clone();
        let weak_note = Arc::downgrade(handle);
        let relay_host = self.clone();
        let reset = ResetFlag(in_flight);
        self.spawn_worker(async move {
            let _reset = reset;
            if reason == relay::HEAL_REASON
                && let Some(state) = &relay_state
                && let Some(version) = state.heal_claim()
                && let Ok(bearer) = edge.bearer().await
            {
                let answer = crate::chat2_checkpoint::post_heal_claim(&http, &edge.url, &chat_id, &bearer, &version.encode()).await;
                state.heal_claim_answered(answer, mode_epoch);
                if answer == crate::chat2_checkpoint::HealClaim::Healed {
                    tracing::info!(chat = %chat_id, "chat2 heal: the room's checkpoint already covers it; nothing sent");
                    return;
                }
            }
            let store = publication_store.clone();
            let chat = chat_id.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                let rejected = store.rejected_chat_updates(&chat).unwrap_or_default();
                let snapshot = snapshot_doc.export_snapshot().ok()?;
                let frontier = loro::LoroDoc::decode_import_blob_meta(&snapshot, true).ok()?.partial_end_vv.encode();
                let vv = loro::VersionVector::decode(&frontier).ok()?;
                let covered_rejections: Vec<String> = rejected.into_iter().filter_map(|(id, bytes)| {
                    loro::LoroDoc::decode_import_blob_meta(&bytes, true).ok()
                        .filter(|m| vv.includes_vv(&m.partial_end_vv)).map(|_| id)
                }).collect();
                Some((snapshot, frontier, covered_rejections))
            }).await;
            let Ok(Some((snapshot, frontier, covered_rejections))) = prepared else {
                return;
            };
            if !checkpoint_fits(snapshot.len()) {
                tracing::warn!(chat = %chat_id, bytes = snapshot.len(), reason, "chat2 checkpoint too big for the room; not sent");
                if let Some(handle) = weak_note.upgrade()
                    && let Ok(version) = loro::VersionVector::decode(&frontier)
                {
                    handle.park_checkpoint_too_large(version);
                }
                if let Some(state) = &relay_state {
                    state.checkpoint_refused(413, "", None);
                }
                return;
            }

            let Ok(bearer) = edge.bearer().await else {
                return;
            };
            let mut commit_flags = String::new();
            if at_floor {
                commit_flags.push_str("&atFloor=1");
            }
            if reason == relay::HEAL_REASON {
                commit_flags.push_str("&heal=1");
            }
            if !at_floor && (reason == "durable-rejection" || !covered_rejections.is_empty()) {
                commit_flags.push_str("&notify=1");
                if !edge.device_id.is_empty()
                    && let Ok(mut parsed) = reqwest::Url::parse("http://placeholder/")
                {
                    parsed.query_pairs_mut().append_pair("device", &edge.device_id);
                    if let Some(q) = parsed.query() {
                        commit_flags.push('&');
                        commit_flags.push_str(q);
                    }
                }
            }
            let Ok(_permit) = cielon_sync::budget::shared().http(cielon_sync::budget::Priority::Background).await else {
                return;
            };
            let size = snapshot.len() as u64;
            let frontier_sent = frontier.clone();
            let parts = chat2_checkpoint_parts(snapshot.len());
            match post_chat2_checkpoint(&http, &edge.url, &chat_id, &bearer, seq_covered, &frontier, &commit_flags, snapshot).await {
                Ok(()) => {
                    tracing::info!(chat = %chat_id, seq_covered, reason, size, parts, "chat2 checkpoint posted");
                    if let Some(handle) = weak_note.upgrade() {
                        handle.clear_checkpoint_too_large();
                    }
                    if let Some(state) = &relay_state
                        && let Ok(version) = loro::VersionVector::decode(&frontier_sent)
                    {
                        state.checkpoint_landed(version, reason, mode_epoch);
                    }
                    if relay_state.is_none() && reason == relay::HEAL_REASON {
                        relay_host.finish_rollback_heal(&chat_id);
                    }
                    if !covered_rejections.is_empty() {
                        if let Some(handle) = weak_note.upgrade() {
                            handle.retire_rejection_batch_ids(
                                &publication_store,
                                &covered_rejections,
                            );
                        } else {
                            for batch_id in &covered_rejections {
                                if let Err(err) =
                                    publication_store.acknowledge_chat_update(&chat_id, batch_id)
                                {
                                    tracing::warn!(%err, "chat2: checkpoint obligation retirement failed; will retry");
                                }
                            }
                        }
                    }

                    if !at_floor
                        && let Some(handle) = weak_note.upgrade()
                        && let Some(client) = &*lock(&handle.chat2)
                    {
                        client.note_checkpoint(seq_covered, size);
                    }
                }
                Err(CheckpointPost::Rejected(status, body)) => {
                    tracing::warn!(chat = %chat_id, status, %body, size, parts, "chat2 checkpoint rejected");
                    if status == 413
                        && let Some(handle) = weak_note.upgrade()
                        && let Ok(version) = loro::VersionVector::decode(&frontier_sent)
                    {
                        handle.park_checkpoint_too_large(version);
                    }
                    if status == 409
                        && relay_state.is_none()
                        && let Some(handle) = weak_note.upgrade()
                        && let Some(client) = &*lock(&handle.chat2)
                    {
                        client.refresh_checkpoint();
                    }
                    if let Some(state) = &relay_state {
                        state.checkpoint_failed();
                        state.checkpoint_refused(status, &body, weak_note.upgrade().as_deref());
                    }
                }
                Err(CheckpointPost::Failed(err)) => {
                    tracing::warn!(chat = %chat_id, error = %err, size, parts, "chat2 checkpoint POST failed");
                    if let Some(state) = &relay_state {
                        state.checkpoint_failed();
                    }
                }
            }
        });
    }

    pub async fn evict_over_budget_async(&self) -> bool {
        let host = self.clone();
        tokio::task::spawn_blocking(move || host.evict_over_budget())
            .await
            .unwrap_or(false)
    }

    fn evict_over_budget(&self) -> bool {
        let _opening = lock(&self.inner.opening);
        let mut by_age: Vec<(i64, String)> = {
            let handles = lock(&self.inner.handles);
            handles
                .values()
                .map(|h| (h.last_access.load(Ordering::Relaxed), h.chat_id.clone()))
                .collect()
        };
        by_age.sort_unstable();
        for (_, chat_id) in by_age {
            let (count, estimate) = {
                let handles = lock(&self.inner.handles);
                (
                    handles.len(),
                    handles
                        .values()
                        .map(|h| h.resident_estimate())
                        .sum::<usize>(),
                )
            };
            if count <= WARM_DOC_CAP && estimate <= cielon_doc::DOC_LRU_BYTE_BUDGET {
                return false;
            }
            let evicted = {
                let mut handles = lock(&self.inner.handles);
                match handles.get(&chat_id) {
                    Some(handle) if !self.pinned(handle) && Arc::strong_count(handle) == 1 => {
                        handles.remove(&chat_id)
                    }
                    _ => None,
                }
            };
            if let Some(handle) = evicted {
                self.save_snapshot_compacted(&handle);
                tracing::debug!(chat = %handle.chat_id, "doc evicted (LRU)");
            }
        }
        let handles = lock(&self.inner.handles);
        handles.len() > WARM_DOC_CAP
            || handles.values().map(|h| h.resident_estimate()).sum::<usize>()
                > cielon_doc::DOC_LRU_BYTE_BUDGET
    }

    fn seed_blocked(&self, handle: &Arc<ChatDocHandle>) -> bool {
        if Arc::strong_count(&handle.doc) > 1 {
            return true;
        }
        if self.is_host(&handle.chat_id) {
            let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
            match handle.doc.read_commands() {
                Ok(commands) => commands
                    .iter()
                    .any(|c| c.status == SessionCommandStatus::Pending && !is_processed(&c.id)),
                Err(_) => true,
            }
        } else {
            false
        }
    }

    fn pinned(&self, handle: &Arc<ChatDocHandle>) -> bool {
        if handle.sync_started.load(Ordering::Acquire) {
            return true;
        }
        if handle.publication_failed.load(Ordering::Acquire) {
            return true;
        }
        if handle.messages_tx.receiver_count() > 0 || handle.queue_tx.receiver_count() > 0 {
            return true;
        }
        if !handle.relay_lets_socket_close() {
            return true;
        }
        if Arc::strong_count(&handle.doc) > 1 {
            return true;
        }
        if self.is_host(&handle.chat_id) {
            let is_processed = |id: &str| self.inner.store.is_processed(id).unwrap_or(false);
            match handle.doc.read_commands() {
                Ok(commands) => commands
                    .iter()
                    .any(|c| c.status == SessionCommandStatus::Pending && !is_processed(&c.id)),
                Err(_) => true,
            }
        } else {
            false
        }
    }

    pub fn probe_open_chats(&self) {
        let handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            if let Some(chat2) = lock(&handle.chat2).as_ref() {
                chat2.probe();
            }
        }
    }

    pub fn probe_edge_reachability(&self) {
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let url = format!("{}/health", edge.url.trim_end_matches('/'));
        let http = self.inner.http.clone();
        self.spawn_worker_on(&runtime, async move {
            let res = http
                .get(&url)
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await;
            if let Ok(res) = res
                && res.status().is_success()
            {
                cielon_sync::wake::notify_online();
            }
        });
    }

    pub fn watch_transfers(&self) -> watch::Receiver<Vec<cielon_proto::TransferProgress>> {
        self.inner.transfers.subscribe()
    }

    fn transfer_progress_set(&self, upload_id: &str, file_name: &str, done: u64, total: u64) {
        self.inner.transfers.send_modify(|list| {
            match list.iter_mut().find(|t| t.upload_id == upload_id) {
                Some(t) => {
                    t.done = done;
                    t.total = total;
                }
                None => list.push(cielon_proto::TransferProgress {
                    upload_id: upload_id.to_string(),
                    file_name: file_name.to_string(),
                    done,
                    total,
                }),
            }
        });
    }

    fn transfer_progress_clear(&self, upload_id: &str) {
        self.inner.transfers.send_modify(|list| {
            list.retain(|t| t.upload_id != upload_id);
        });
    }

    pub fn watch_connectivity(&self) -> watch::Receiver<cielon_proto::Connectivity> {
        let tx = self
            .inner
            .connectivity
            .get_or_init(|| watch::channel(self.compute_connectivity()).0);
        let rx = tx.subscribe();
        if !self.inner.connectivity_started.swap(true, Ordering::SeqCst)
            && tokio::runtime::Handle::try_current().is_ok()
        {
            let host = self.clone();
            self.spawn_worker(async move {
                let mut held = 0u32;
                loop {
                    if !host.edge_expected() {
                        if host.inner.workspace.get().is_some() {
                            std::future::pending::<()>().await;
                        }
                        host.inner.workspace_wired.notified().await;
                        continue;
                    }
                    if held >= CONNECTIVITY_SETTLE_TICKS {
                        tokio::time::sleep_until(cielon_sync::wake::next_beat(CONNECTIVITY_STEADY))
                            .await;
                    } else {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    }
                    let next = host.compute_connectivity();
                    let healthy = connectivity_healthy(&next);
                    let changed = host.inner.connectivity.get().is_some_and(|tx| {
                        tx.send_if_modified(|cur| {
                            if *cur == next {
                                false
                            } else {
                                *cur = next;
                                true
                            }
                        })
                    });
                    let timing = lock(&host.inner.connectivity_grace).timing();
                    held = if changed || timing || !healthy { 0 } else { held.saturating_add(1) };
                }
            });
        }
        rx
    }

    fn edge_expected(&self) -> bool {
        self.inner.config.edge.is_some() || self.workspace().is_some_and(|w| w.edge_expected())
    }

    fn compute_connectivity(&self) -> cielon_proto::Connectivity {
        use cielon_proto::{ChatConnectivity, Connectivity, ConnectivityState};
        let workspace = self.workspace();
        if !self.edge_expected() {
            return Connectivity::default();
        }
        let now = std::time::Instant::now();
        let mut handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        handles.sort_by(|a, b| a.chat_id.cmp(&b.chat_id));
        let mut grace = lock(&self.inner.connectivity_grace);
        grace.retain_chats(|id| handles.iter().any(|handle| handle.chat_id == id));
        let chats = handles
            .into_iter()
            .map(|handle| {
                let snapshot = ChatConnectionSnapshot::read(&handle);
                let stats = snapshot.stats.unwrap_or_default();
                let connected = !grace.degraded(
                    GraceKey::Chat(&handle.chat_id),
                    snapshot.sync_expected() && !stats.connected,
                    now,
                );
                ChatConnectivity {
                    sync_state: self.chat_sync_state_for_handle(&handle, &snapshot),
                    chat_id: handle.chat_id.clone(),
                    connected,
                    delivery_live: snapshot.delivery_live,
                    pending_pushes: stats.pending_pushes,
                }
            })
            .collect();
        let reconnect = workspace.as_ref().and_then(|w| w.reconnect_state());
        let registry_connected = workspace
            .as_ref()
            .and_then(|w| w.sync_status())
            .is_some_and(|s| s.connected);
        let path_offline =
            grace.degraded(GraceKey::OsPath, cielon_sync::wake::path_is_offline(), now);
        let registry_down = grace.degraded(GraceKey::Registry, !registry_connected, now);
        let (state, retry_at_ms, last_failure) = if path_offline {
            (
                ConnectivityState::Offline,
                0,
                reconnect.and_then(|r| r.last_failure),
            )
        } else if !registry_down {
            (ConnectivityState::Connected, 0, None)
        } else {
            let reconnect = reconnect.unwrap_or_default();
            (
                ConnectivityState::Reconnecting,
                reconnect.retry_at_ms,
                reconnect.last_failure,
            )
        };
        Connectivity {
            state,
            retry_at_ms,
            last_failure,
            chats,
        }
    }

    pub fn chat_sync_state(&self, chat_id: &str) -> cielon_proto::ChatSyncState {
        use cielon_proto::ChatSyncState as S;
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        let Some(handle) = handle else {
            return S::Local;
        };
        let snapshot = ChatConnectionSnapshot::read(&handle);
        self.chat_sync_state_for_handle(&handle, &snapshot)
    }

    fn chat_sync_state_for_handle(
        &self,
        handle: &ChatDocHandle,
        snapshot: &ChatConnectionSnapshot,
    ) -> cielon_proto::ChatSyncState {
        use cielon_proto::ChatSyncState as S;
        if handle.publication_failed.load(Ordering::Acquire) {
            return S::StorageError;
        }
        if self.inner.config.edge.is_none() {
            return S::Local;
        }
        if !snapshot.sync_started {
            return if snapshot.sync_requested {
                S::Waiting
            } else {
                S::Local
            };
        }
        match snapshot.stats {
            Some(stats) if snapshot.delivery_live && stats.pending_pushes == 0 => S::Synced,
            Some(_) if !snapshot.delivery_live && cielon_sync::wake::path_is_offline() => S::Offline,
            _ => S::Connecting,
        }
    }

    pub fn sync_resources(&self) -> serde_json::Value {
        let handles = lock(&self.inner.handles);
        let mut reasons =
            serde_json::json!({"views":0,"writers":0,"storageFailures":0,"connections":0});
        let mut waiting = 0usize;
        let mut oldest = 0i64;
        for h in handles.values() {
            if h.messages_tx.receiver_count() > 0 || h.queue_tx.receiver_count() > 0 {
                reasons["views"] = (reasons["views"].as_u64().unwrap() + 1).into();
            }
            if h.writers.load(Ordering::Acquire) > 0 {
                reasons["writers"] = (reasons["writers"].as_u64().unwrap() + 1).into();
            }
            if h.publication_failed.load(Ordering::Acquire) {
                reasons["storageFailures"] =
                    (reasons["storageFailures"].as_u64().unwrap() + 1).into();
            }
            if h.sync_started.load(Ordering::Acquire) {
                reasons["connections"] = (reasons["connections"].as_u64().unwrap() + 1).into();
            } else if h.sync_requested.load(Ordering::Acquire) {
                waiting += 1;
                oldest = oldest.max(now_ms() - h.last_access.load(Ordering::Relaxed));
            }
        }
        #[cfg(target_os = "linux")]
        let open_fds = std::fs::read_dir("/proc/self/fd")
            .ok()
            .map(|fds| fds.count());
        #[cfg(not(target_os = "linux"))]
        let open_fds: Option<usize> = None;
        #[cfg(unix)]
        let fd_limit = unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            (libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0).then_some(limit.rlim_cur as u64)
        };
        #[cfg(not(unix))]
        let fd_limit: Option<u64> = None;
        serde_json::json!({
            "budget": cielon_sync::budget::shared().stats(),
            "activeClientLimit": ACTIVE_SYNC_CAP,
            "openDocuments": handles.len(), "waitingDocuments": waiting,
            "documentLoads": self.inner.document_loads.load(Ordering::Relaxed),
            "oldestWaitingAccessAgeMs": oldest, "retainedBy": reasons,
            "openFileDescriptors": open_fds, "fileDescriptorLimit": fd_limit,
            "durable": self.inner.store.sync_work_counts().ok().map(|(batches, jobs)| serde_json::json!({"pendingBatches": batches, "pendingJobs": jobs})),
        })
    }

    pub fn sync_statuses(&self) -> Vec<(String, Option<cielon_sync::ChatStatsSnapshot>)> {
        let handles: Vec<Arc<ChatDocHandle>> =
            lock(&self.inner.handles).values().cloned().collect();
        let mut rows: Vec<(String, Option<cielon_sync::ChatStatsSnapshot>)> = handles
            .iter()
            .map(|h| {
                (
                    h.chat_id.clone(),
                    lock(&h.chat2).as_ref().map(|client| client.stats()),
                )
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    pub fn purge_chat(&self, chat_id: &str) {
        let removed = lock(&self.inner.handles).remove(chat_id);
        self.finish_purge_chat(chat_id, removed);
    }

    pub async fn purge_chat_async(&self, chat_id: &str) {
        let removed = lock(&self.inner.handles).remove(chat_id);
        let host = self.clone();
        let id = chat_id.to_owned();
        let _ = tokio::task::spawn_blocking(move || host.finish_purge_chat(&id, removed)).await;
    }

    fn finish_purge_chat(&self, chat_id: &str, removed: Option<Arc<ChatDocHandle>>) {
        drop(removed);
        if let Err(err) = self.inner.store.delete_snapshot(chat_id) {
            tracing::warn!(chat = %chat_id, error = %err, "snapshot delete failed");
        }
    }

    // A direct device RPC has no ChatRoom author record. Bind the authenticated
    // grant to the host-generated command id outside the peer-writable document.
    // Neither a missing record nor a forged CRDT author permits local execution.
    fn peer_grant_path(&self, chat_id: &str, command_id: &str) -> std::path::PathBuf {
        let mut digest = Sha256::new();
        digest.update(chat_id.as_bytes());
        digest.update([0]);
        digest.update(command_id.as_bytes());
        self.inner
            .store
            .path()
            .with_file_name("pending-peer-grants")
            .join(format!("{:x}.json", digest.finalize()))
    }

    fn persist_peer_grant(
        &self,
        chat_id: &str,
        id: &str,
        grant: &cielon_proto::SharedPeerGrant,
        kind: cielon_doc::SessionCommandKind,
    ) -> Result<(), EngineError> {
        let bytes = serde_json::to_vec(&(grant, kind))
            .map_err(|err| EngineError::Other(err.to_string()))?;
        crate::runner::write_private_atomic(&self.peer_grant_path(chat_id, id), &bytes)?;
        Ok(())
    }

    fn verified_peer_grant(
        &self,
        chat_id: &str,
        id: &str,
        author: Option<&str>,
        share: &cielon_proto::ShareSummary,
    ) -> Option<(
        cielon_proto::SharedPeerGrant,
        cielon_doc::SessionCommandKind,
    )> {
        let data = std::fs::read(self.peer_grant_path(chat_id, id)).ok()?;
        let (grant, kind): (cielon_proto::SharedPeerGrant, _) =
            serde_json::from_slice(&data).ok()?;
        (grant.role.can_drive()
            && grant.org_id == share.org_id
            && grant.root_chat_id == share.root_chat_id
            && grant.host_kind == share.host_kind
            && share.host_device_id == self.device_id()
            && author == Some(grant.user_id.as_str()))
        .then_some((grant, kind))
    }

    fn queue_peer(&self) -> Option<(String, cielon_proto::SharedPeerGrant)> {
        let cielon_rpc::Caller::Peer {
            device,
            grant: Some(grant),
        } = cielon_rpc::caller()
        else {
            return None;
        };
        let device = device
            .filter(|id| !id.is_empty() && id != self.device_id())
            .unwrap_or_else(|| format!("shared-peer-{}", new_id()));
        Some((device, grant))
    }

    pub fn queue_command(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
    ) -> Result<String, EngineError> {
        self.queue_command_with_transfers_and_origin(chat_id, payload, Vec::new(), None)
    }

    pub(crate) fn queue_command_with_origin(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
        origin: Option<DelegatedOrigin>,
    ) -> Result<String, EngineError> {
        self.queue_command_with_transfers_and_origin(chat_id, payload, Vec::new(), origin)
    }

    pub(crate) fn pending_input(&self, chat_id: &str) -> Result<Option<String>, EngineError> {
        let handle = self.open(chat_id)?;
        let entries = handle.doc.read_entries_shared()?;
        Ok(entries.iter().rev().flat_map(|e| e.parts.iter().rev()).find_map(|part| match part {
            cielon_doc::MessagePart::Input { request_id, resolved: false, .. } => Some(request_id.clone()),
            _ => None,
        }))
    }

    pub(crate) fn mark_sent_by(&self, chat_id: &str, id: &str, by: serde_json::Value) -> Result<(), EngineError> {
        self.open(chat_id)?.doc.mark_sent_by(id, by)?;
        Ok(())
    }

    pub fn queue_command_with_transfers(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) -> Result<String, EngineError> {
        self.queue_command_with_transfers_and_origin(chat_id, payload, transfers, None)
    }

    pub(crate) fn queue_command_with_transfers_and_origin(
        &self,
        chat_id: &str,
        payload: SessionCommandPayload,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
        origin: Option<DelegatedOrigin>,
    ) -> Result<String, EngineError> {
        self.ensure_writable(chat_id)?;
        tracing::debug!(target: "first_word", chat = %chat_id, "queue command");
        let handle = self.open(chat_id)?;
        let peer = self.queue_peer();
        // The attachment outbox is for local submissions only. It recreates
        // commands later without the submitting RPC's authentication context.
        if peer.is_none() && origin.is_none() && matches!(
            payload,
            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
        ) && let Some(id) = self.hold_if_needed(chat_id, &payload, &transfers)?
        {
            self.inner.store.record_local_owner_command(&id, now_ms())?;
            self.unarchive_on_send(chat_id);
            return Ok(id);
        }
        let delegated = origin.is_some();
        let id = if peer.is_some() {
            format!("peer-{}", new_id())
        } else if delegated {
            // A recovered command without its in-memory attribution cannot
            // become an ordinary owner command.
            format!("delegated-{}", new_id())
        } else {
            new_id()
        };
        if let Some(origin) = origin {
            lock(&self.inner.delegated_command_origins).insert(id.clone(), origin);
        }
        let now = now_ms();
        let based_on = if matches!(payload, SessionCommandPayload::Interrupt {}) {
            let has_pending_prompt = handle.doc.read_commands().ok().is_some_and(|cmds| {
                cmds.iter().any(|c| {
                    c.status == SessionCommandStatus::Pending
                        && matches!(
                            c.payload,
                            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                        )
                })
            });
            if has_pending_prompt {
                None
            } else {
                handle
                    .doc
                    .read_entries_shared()?
                    .iter()
                    .rev()
                    .find(|m| !m.human_only)
                    .filter(|m| {
                        m.role == MessageRole::Assistant
                            && m.status == Some(MessageStatus::Streaming)
                    })
                    .map(|m| CommandBasedOn {
                        turn_id: Some(m.id.clone()),
                        frontier: None,
                    })
            }
        } else {
            handle.doc.read_entries_shared()?.last().map(|m| CommandBasedOn {
                turn_id: Some(m.id.clone()),
                frontier: None,
            })
        };
        let is_message = matches!(
            payload,
            SessionCommandPayload::Run { .. }
                | SessionCommandPayload::Steer { .. }
                | SessionCommandPayload::PostMessage { .. }
        );
        let entry = SessionCommandEntry {
            id: id.clone(),
            payload,
            issued_by: peer
                .as_ref()
                .map_or_else(|| self.device_id().to_owned(), |(id, _)| id.clone()),
            issued_at: now,
            based_on,
            expires_at: Some(now + self.command_ttl(chat_id)),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: peer.as_ref().map(|(_, grant)| grant.user_id.clone()),
            verified_by_edge: None,
        };
        if let Some((_, grant)) = &peer {
            handle.doc.mark_was_shared()?;
            self.persist_peer_grant(chat_id, &id, grant, entry.kind())?;
        } else if !delegated {
            self.inner.store.record_local_owner_command(&id, now)?;
        }
        if let Err(error) = handle.doc.queue_command(&entry) {
            if peer.is_some() {
                let _ = std::fs::remove_file(self.peer_grant_path(chat_id, &id));
            }
            return Err(error.into());
        }
        if is_message {
            self.unarchive_on_send(chat_id);
        }
        if self.remote_host_for(chat_id).is_some()
            && self.org_sync().and_then(|o| o.share_for(chat_id)).is_some()
            && let Some(chat2) = lock(&handle.chat2).as_ref()
            && !chat2.is_read_only()
        {
            let _ = chat2.send_driver_cmd_with_kind(&id, Some(Self::command_author_kind(&entry.payload)));
        }
        self.nudge_remote_host(chat_id);
        self.spawn_command_delivery(chat_id, entry, transfers);
        Ok(id)
    }

    fn unarchive_on_send(&self, chat_id: &str) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        match workspace.chat(chat_id) {
            Ok(Some(chat)) if chat.archived => {
                if let Err(err) = workspace.set_chat_archived(chat_id, false) {
                    tracing::warn!(chat = %chat_id, error = %err, "unarchive on send failed");
                } else if let Some(org_sync) = self.org_sync() {
                    org_sync.sync_share_archived(chat_id, false);
                }
            }
            _ => {}
        }
    }

    pub fn queue_message(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_behavior(chat_id, text, attachments, false)
    }

    pub fn queue_message_with_behavior(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
    ) -> Result<String, EngineError> {
        self.queue_message_with_transfers(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            Vec::new(),
        )
    }

    pub fn queue_message_with_transfers(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_config(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            transfers,
            None,
        )
    }

    pub fn queue_message_with_config(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
        config: Option<cielon_proto::ChatConfig>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_config_and_proposal(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            transfers,
            config,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn queue_message_with_config_and_proposal(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
        config: Option<cielon_proto::ChatConfig>,
        proposal_apply: Option<cielon_proto::QueuedProposalApply>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_config_proposal_and_id(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            transfers,
            config,
            proposal_apply,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn queue_message_with_config_proposal_and_id(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
        config: Option<cielon_proto::ChatConfig>,
        proposal_apply: Option<cielon_proto::QueuedProposalApply>,
        message_id: Option<String>,
    ) -> Result<String, EngineError> {
        self.queue_message_with_config_proposal_id_and_origin(
            chat_id,
            text,
            attachments,
            hold_for_turn_end,
            transfers,
            config,
            proposal_apply,
            message_id,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn queue_message_with_config_proposal_id_and_origin(
        &self,
        chat_id: &str,
        text: &str,
        attachments: Vec<String>,
        hold_for_turn_end: bool,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
        config: Option<cielon_proto::ChatConfig>,
        proposal_apply: Option<cielon_proto::QueuedProposalApply>,
        message_id: Option<String>,
        origin: Option<DelegatedOrigin>,
    ) -> Result<String, EngineError> {
        self.ensure_writable(chat_id)?;
        let handle = self.open(chat_id)?;
        let peer = self.queue_peer();
        let delegated = origin.is_some();
        let id = if peer.is_some() {
            format!("peer-{}", new_id())
        } else {
            message_id
                .filter(|id| !id.trim().is_empty())
                .unwrap_or_else(new_id)
        };
        if let Some(origin) = origin {
            handle
                .doc
                .set_queued_meta(&id, None, Some(&format!("delegated-{}", new_id())))?;
            self.record_delegated_message_origin(chat_id, &id, origin);
        }
        let now = now_ms();
        let item = QueuedMessage {
            id: id.clone(),
            text: queued_row_text(text, !attachments.is_empty()).to_string(),
            attachments,
            hold_for_turn_end,
            issued_by: peer
                .as_ref()
                .map_or_else(|| self.device_id().to_owned(), |(id, _)| id.clone()),
            issued_at: now,
            edited_at: None,
            delivery_gate: None,
            config,
            proposal_apply,
        };
        if peer.is_none() && !delegated {
            self.inner.store.record_local_owner_command(&id, now)?;
        }
        if peer.is_none() && !delegated && self.hold_row_if_needed(chat_id, &item, &transfers)? {
            self.unarchive_on_send(chat_id);
            return Ok(id);
        }
        if let Some((_, grant)) = &peer {
            // Stamp before publishing the row, including when another send is held.
            handle.doc.mark_was_shared()?;
            handle
                .doc
                .set_queued_meta(&id, Some(&grant.user_id), Some(&id))?;
            self.persist_peer_grant(chat_id, &id, grant, cielon_doc::SessionCommandKind::Run)?;
        }
        if let Err(err) = handle.doc.push_queued(&item) {
            if peer.is_some() {
                let _ = std::fs::remove_file(self.peer_grant_path(chat_id, &id));
                let _ = handle.doc.clear_queued_meta(&id);
            }
            return Err(err.into());
        }
        handle.publish_queue();
        if self.remote_host_for(chat_id).is_some()
            && self.org_sync().and_then(|o| o.share_for(chat_id)).is_some()
        {
            if let Some(chat2) = lock(&handle.chat2).as_ref()
                && !chat2.is_read_only()
            {
                let _ = chat2.send_driver_cmd_with_kind(&id, Some(cielon_proto::CommandAuthorKind::Run));
            }
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let host = self.clone();
                let chat = chat_id.to_string();
                let cmd_id = id.clone();
                self.spawn_worker_on(&rt, async move {
                    if let Some(org) = host.org_sync()
                        && org.has_edge()
                    {
                        let _ = org
                            .record_command_author(
                                &chat,
                                &cmd_id,
                                Some(cielon_proto::CommandAuthorKind::Run),
                            )
                            .await;
                    }
                });
            }
        }
        self.spawn_row_transfers(chat_id, transfers);
        self.unarchive_on_send(chat_id);
        self.nudge_remote_host(chat_id);
        Ok(id)
    }

    pub fn update_queued_message(
        &self,
        chat_id: &str,
        id: &str,
        text: &str,
    ) -> Result<bool, EngineError> {
        self.ensure_writable(chat_id)?;
        let handle = self.open(chat_id)?;
        let changed = handle.doc.set_queued_text(id, text, now_ms())?;
        if changed {
            handle.publish_queue();
        }
        Ok(changed)
    }

    pub fn move_queued_message(
        &self,
        chat_id: &str,
        id: &str,
        to_index: usize,
    ) -> Result<bool, EngineError> {
        self.ensure_writable(chat_id)?;
        let handle = self.open(chat_id)?;
        let changed = handle.doc.move_queued(id, to_index)?;
        if changed {
            handle.publish_queue();
        }
        Ok(changed)
    }

    pub async fn remove_queued_message(
        &self,
        chat_id: &str,
        id: &str,
    ) -> Result<bool, EngineError> {
        self.ensure_writable(chat_id)?;
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let (removed, was_head_gated) = {
            let _drain = handle.drain_lock.lock().await;
            let was_head_gated = handle
                .doc
                .read_queue()?
                .first()
                .is_some_and(|head| head.id == id && head.delivery_gate.is_some());
            let binding = handle.doc.queued_meta(id);
            let removed = handle.doc.remove_queued(id)?;
            if removed {
                if let Some((_, Some(cid))) = binding
                    && cid.starts_with("peer-")
                {
                    let _ = std::fs::remove_file(self.peer_grant_path(chat_id, &cid));
                }
                let _ = handle.doc.clear_queued_meta(id);
                handle.publish_queue();
            }
            (removed, was_head_gated)
        };
        if removed && was_head_gated {
            self.drain_queue(&handle).await;
        }
        Ok(removed)
    }

    pub async fn begin_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        owner_device_id: &str,
        owner_instance_id: &str,
    ) -> Result<BeginQueueEditOutcome, EngineError> {
        self.ensure_writable(chat_id)?;
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let now = now_ms();
        let Some(item) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(BeginQueueEditOutcome::Missing);
        };
        if let Some(QueueDeliveryGate::Editing {
            owner_device_id: held_device,
            owner_instance_id: held_instance,
            expires_at_ms,
            ..
        }) = &item.delivery_gate
            && *expires_at_ms > now
            && !(held_device == owner_device_id && held_instance == owner_instance_id)
        {
            return Ok(BeginQueueEditOutcome::Locked {
                owner_device_id: held_device.clone(),
                expires_at_ms: *expires_at_ms,
            });
        }

        let lease_id = new_id();
        let expires_at_ms = now + QUEUE_EDIT_LEASE_MS;
        let gate = QueueDeliveryGate::Editing {
            lease_id: lease_id.clone(),
            owner_device_id: owner_device_id.to_string(),
            owner_instance_id: owner_instance_id.to_string(),
            acquired_at_ms: now,
            expires_at_ms,
            base_text_hash: queue_text_hash(&item.text),
        };
        let base_text_hash = queue_text_hash(&item.text);
        if !handle.doc.set_queued_delivery_gate(id, Some(&gate))? {
            return Ok(BeginQueueEditOutcome::Missing);
        }
        handle.publish_queue();
        self.save_snapshot(&handle);
        self.arm_queue_edit_expiry(&handle, id, &lease_id, expires_at_ms);
        Ok(BeginQueueEditOutcome::Acquired {
            lease_id,
            text: item.text,
            attachments: item.attachments,
            base_text_hash,
            expires_at_ms,
        })
    }

    pub async fn renew_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
    ) -> Result<RenewQueueEditOutcome, EngineError> {
        self.ensure_writable(chat_id)?;
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let now = now_ms();
        let Some(item) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(RenewQueueEditOutcome::Missing);
        };
        let QueueDeliveryGate::Editing {
            lease_id: current,
            owner_device_id,
            owner_instance_id,
            acquired_at_ms,
            expires_at_ms,
            base_text_hash,
        } = item
            .delivery_gate
            .unwrap_or(QueueDeliveryGate::ReviewRequired {
                previous_lease_id: String::new(),
                owner_device_id: String::new(),
                since_ms: now,
                base_text_hash: String::new(),
            })
        else {
            return Ok(RenewQueueEditOutcome::Lost);
        };
        if current != lease_id || expires_at_ms <= now {
            if current == lease_id && expires_at_ms <= now {
                let review = QueueDeliveryGate::ReviewRequired {
                    previous_lease_id: current,
                    owner_device_id,
                    since_ms: now,
                    base_text_hash,
                };
                let _ = handle.doc.set_queued_delivery_gate(id, Some(&review));
                handle.publish_queue();
                self.save_snapshot(&handle);
            }
            return Ok(RenewQueueEditOutcome::Lost);
        }
        let expires_at_ms = now + QUEUE_EDIT_LEASE_MS;
        let renewed = QueueDeliveryGate::Editing {
            lease_id: current,
            owner_device_id,
            owner_instance_id,
            acquired_at_ms,
            expires_at_ms,
            base_text_hash,
        };
        if !handle.doc.set_queued_delivery_gate(id, Some(&renewed))? {
            return Ok(RenewQueueEditOutcome::Missing);
        }
        handle.publish_queue();
        self.arm_queue_edit_expiry(&handle, id, lease_id, expires_at_ms);
        Ok(RenewQueueEditOutcome::Renewed { expires_at_ms })
    }

    pub async fn finish_queued_message_edit(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
        action: FinishQueueEditAction,
        text: Option<&str>,
        expected_text_hash: Option<&str>,
    ) -> Result<FinishQueueEditOutcome, EngineError> {
        self.finish_queued_message_edit_with_attachments(
            chat_id,
            id,
            lease_id,
            action,
            text,
            expected_text_hash,
            None,
        )
        .await
    }

    pub async fn finish_queued_message_edit_with_attachments(
        &self,
        chat_id: &str,
        id: &str,
        lease_id: &str,
        action: FinishQueueEditAction,
        text: Option<&str>,
        expected_text_hash: Option<&str>,
        attachments: Option<&[String]>,
    ) -> Result<FinishQueueEditOutcome, EngineError> {
        self.ensure_writable(chat_id)?;
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        if action == FinishQueueEditAction::Commit
            && (text.is_none() || expected_text_hash.is_none())
        {
            return Err(EngineError::Other(
                "commit requires text and expectedTextHash".into(),
            ));
        }
        let handle = self.open(chat_id)?;
        let outcome = {
            let _drain = handle.drain_lock.lock().await;
            let Some(item) = handle
                .doc
                .read_queue()?
                .into_iter()
                .find(|item| item.id == id)
            else {
                return Ok(FinishQueueEditOutcome::Missing);
            };
            let (current_lease, base_text_hash) = match &item.delivery_gate {
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    base_text_hash,
                    ..
                }) => (lease_id, base_text_hash),
                Some(QueueDeliveryGate::ReviewRequired {
                    previous_lease_id,
                    base_text_hash,
                    ..
                }) => (previous_lease_id, base_text_hash),
                None => return Ok(FinishQueueEditOutcome::Lost),
            };
            if current_lease != lease_id {
                return Ok(FinishQueueEditOutcome::Lost);
            }
            if action == FinishQueueEditAction::Commit
                && (expected_text_hash != Some(base_text_hash.as_str())
                    || queue_text_hash(&item.text) != *base_text_hash)
            {
                return Ok(FinishQueueEditOutcome::Conflict {
                    current_text: item.text,
                });
            }

            let replacement = match action {
                FinishQueueEditAction::Commit => Some(queued_row_text(
                    text.unwrap_or_default(),
                    attachments.map_or(!item.attachments.is_empty(), |kept| !kept.is_empty()),
                )),
                FinishQueueEditAction::Cancel | FinishQueueEditAction::ReleaseUnchanged => None,
                FinishQueueEditAction::Discard => Some(""),
            };
            if !handle.doc.finish_queued_edit_with_attachments(
                id,
                replacement,
                if action == FinishQueueEditAction::Commit {
                    attachments
                } else {
                    None
                },
                now_ms(),
            )? {
                return Ok(FinishQueueEditOutcome::Missing);
            }
            handle.publish_queue();
            self.save_snapshot(&handle);
            match action {
                FinishQueueEditAction::Commit => FinishQueueEditOutcome::Committed,
                FinishQueueEditAction::Cancel => FinishQueueEditOutcome::Cancelled,
                FinishQueueEditAction::Discard => FinishQueueEditOutcome::Discarded,
                FinishQueueEditAction::ReleaseUnchanged => FinishQueueEditOutcome::Released,
            }
        };
        self.drain_queue(&handle).await;
        Ok(outcome)
    }

    fn arm_existing_queue_edit_expiries(&self, handle: &Arc<ChatDocHandle>) {
        let Ok(queue) = handle.doc.read_queue() else {
            return;
        };
        for item in queue {
            if let Some(QueueDeliveryGate::Editing {
                lease_id,
                expires_at_ms,
                ..
            }) = item.delivery_gate
            {
                self.arm_queue_edit_expiry(handle, &item.id, &lease_id, expires_at_ms);
            }
        }
    }

    fn arm_queue_edit_expiry(
        &self,
        handle: &Arc<ChatDocHandle>,
        id: &str,
        lease_id: &str,
        expires_at_ms: i64,
    ) {
        let delay_ms = expires_at_ms.saturating_sub(now_ms()).max(0) as u64;
        let host = self.clone();
        let handle = handle.clone();
        let id = id.to_string();
        let lease_id = lease_id.to_string();
        self.spawn_worker(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            host.expire_queued_message_edit(&handle, &id, &lease_id, expires_at_ms)
                .await;
        });
    }

    async fn expire_queued_message_edit(
        &self,
        handle: &Arc<ChatDocHandle>,
        id: &str,
        lease_id: &str,
        scheduled_expires_at_ms: i64,
    ) {
        let changed = {
            let _drain = handle.drain_lock.lock().await;
            let Ok(queue) = handle.doc.read_queue() else {
                return;
            };
            let Some(item) = queue.into_iter().find(|item| item.id == id) else {
                return;
            };
            let Some(QueueDeliveryGate::Editing {
                lease_id: current_lease_id,
                owner_device_id,
                expires_at_ms,
                base_text_hash,
                ..
            }) = item.delivery_gate
            else {
                return;
            };
            if current_lease_id != lease_id
                || expires_at_ms != scheduled_expires_at_ms
                || expires_at_ms > now_ms()
            {
                return;
            }
            let review = QueueDeliveryGate::ReviewRequired {
                previous_lease_id: current_lease_id,
                owner_device_id,
                since_ms: now_ms(),
                base_text_hash,
            };
            let Ok(changed) = handle.doc.set_queued_delivery_gate(id, Some(&review)) else {
                return;
            };
            if changed {
                handle.publish_queue();
                self.save_snapshot(handle);
            }
            changed
        };
        if changed {
            self.drain_queue(handle).await;
        }
    }

    pub async fn send_queued_now(&self, chat_id: &str, id: &str) -> Result<bool, EngineError> {
        self.ensure_writable(chat_id)?;
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let Some(candidate) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(false);
        };
        if candidate.delivery_gate.is_some() {
            return Err(EngineError::Other(
                "queued message is blocked for editing or review".into(),
            ));
        }
        let Some(item) = handle.doc.take_queued(id)? else {
            return Ok(false);
        };
        let was_paused = handle.queue_paused.swap(false, Ordering::AcqRel);
        handle.publish_queue();
        if let Err(err) = self
            .dispatch_queued(&handle, &item, QueueSend::Interrupt)
            .await
        {
            if was_paused {
                handle.queue_paused.store(true, Ordering::Release);
            }
            self.reinsert_failed_queued(&handle, &item, &err);
            return Err(err);
        }
        Ok(true)
    }

    pub async fn steer_queued_now(&self, chat_id: &str, id: &str) -> Result<bool, EngineError> {
        self.ensure_writable(chat_id)?;
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!(
                "device {} does not host chat {chat_id}",
                self.inner.config.device_id
            )));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        let Some(candidate) = handle
            .doc
            .read_queue()?
            .into_iter()
            .find(|item| item.id == id)
        else {
            return Ok(false);
        };
        if !self.missing_row_attachments(&candidate).is_empty() {
            return Err(EngineError::Other(
                "this message's images are still uploading".into(),
            ));
        }
        if candidate.delivery_gate.is_some() {
            return Err(EngineError::Other(
                "queued message is blocked for editing or review".into(),
            ));
        }
        if self.sessions().is_some_and(|sessions| {
            sessions.defers_to_turn_end(chat_id, None)
                || candidate
                    .config
                    .as_ref()
                    .is_some_and(|cfg| !sessions.live_run_matches_config(chat_id, cfg))
        }) {
            let Some(item) = handle.doc.take_queued(id)? else {
                return Ok(false);
            };
            handle
                .doc
                .insert_queued(handle.steer_slot(&item.id)?, &item)?;
            handle.queue_paused.store(false, Ordering::Release);
            handle.publish_queue();
            return Ok(true);
        }
        let Some(item) = handle.doc.take_queued(id)? else {
            return Ok(false);
        };
        let was_paused = handle.queue_paused.swap(false, Ordering::AcqRel);
        handle.publish_queue();
        if let Err(err) = self.dispatch_queued(&handle, &item, QueueSend::Steer).await {
            if was_paused {
                handle.queue_paused.store(true, Ordering::Release);
            }
            self.reinsert_failed_queued(&handle, &item, &err);
            return Err(err);
        }
        Ok(true)
    }

    pub async fn drain_queue(&self, handle: &Arc<ChatDocHandle>) {
        let Some(_dispatch) = self.dispatch_guard() else {
            return;
        };
        let Some(sessions) = self.sessions() else {
            return;
        };
        if !self.is_host(&handle.chat_id) {
            return;
        }
        let _drain = handle.drain_lock.lock().await;
        self.thaw_recovered_queue(handle, &sessions);
        if handle.queue_paused.load(Ordering::Acquire) {
            return;
        }
        loop {
            let Ok(Some(head)) = handle.doc.read_queue().map(|q| q.into_iter().next()) else {
                return;
            };
            match &head.delivery_gate {
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    owner_device_id,
                    expires_at_ms,
                    base_text_hash,
                    ..
                }) if *expires_at_ms <= now_ms() => {
                    let review = QueueDeliveryGate::ReviewRequired {
                        previous_lease_id: lease_id.clone(),
                        owner_device_id: owner_device_id.clone(),
                        since_ms: now_ms(),
                        base_text_hash: base_text_hash.clone(),
                    };
                    let _ = handle.doc.set_queued_delivery_gate(&head.id, Some(&review));
                    handle.publish_queue();
                    self.save_snapshot(handle);
                    return;
                }
                Some(QueueDeliveryGate::Editing {
                    lease_id,
                    expires_at_ms,
                    ..
                }) => {
                    self.arm_queue_edit_expiry(handle, &head.id, lease_id, *expires_at_ms);
                    return;
                }
                Some(QueueDeliveryGate::ReviewRequired { .. }) => return,
                None => {}
            }
            if sessions.turn_in_flight(&handle.chat_id) {
                return;
            }
            if sessions.holds_background_work(&handle.chat_id) {
                let effective_cfg = head.config.clone().or_else(|| {
                    self.workspace()
                        .and_then(|ws| ws.chat_config(&handle.chat_id))
                });
                if let Some(cfg) = effective_cfg
                    && sessions.config_requires_transport_restart(&handle.chat_id, cfg.harness, cfg.access)
                {
                    return;
                }
            }
            let missing = self.missing_row_attachments(&head);
            if !missing.is_empty() {
                self.fetch_from_store(&handle.chat_id, &missing);
                if self.row_bytes_lost(&head, &missing) && self.fail_queued_row(handle, &head) {
                    self.forget_store_looks(&missing);
                    continue;
                }
                tracing::info!(chat = %handle.chat_id, row = %head.id,
                    "queued row held: attachment bytes in transit");
                self.arm_attachment_wait(handle);
                return;
            }
            let send = QueueSend::NextTurn;
            let Ok(Some(item)) = handle.doc.take_queued(&head.id) else {
                return;
            };
            lock(&handle.steered_rows).retain(|row| row != &item.id);
            handle.publish_queue();
            if let Err(err) = self.dispatch_queued(handle, &item, send).await {
                tracing::warn!(chat = %handle.chat_id, error = %err, "queued send failed");
                // Unauthorized or expired remote queued sends (e.g., 15m/one_turn control grant expired or revoked while queued)
                // fail closed and are dropped rather than deadlocking the owner's ordinary queue items.
                if item.proposal_apply.is_none() && matches!(err, EngineError::PermissionDenied(_)) {
                    self.save_snapshot(handle);
                    continue;
                }
                let gated = self.reinsert_failed_queued(handle, &item, &err);
                if !gated {
                    handle.queue_paused.store(true, Ordering::Release);
                }
                return;
            }
        }
    }

    fn reinsert_failed_queued(
        &self,
        handle: &Arc<ChatDocHandle>,
        item: &QueuedMessage,
        err: &EngineError,
    ) -> bool {
        let mut to_insert = item.clone();
        if let Some(binding) = &item.proposal_apply
            && matches!(err, EngineError::PermissionDenied(_))
        {
            to_insert.delivery_gate = Some(QueueDeliveryGate::ReviewRequired {
                previous_lease_id: format!("proposal:{}", binding.proposal_id),
                owner_device_id: item.issued_by.clone(),
                since_ms: now_ms(),
                base_text_hash: String::new(),
            });
            let _ = handle.doc.insert_queued(0, &to_insert);
            handle.publish_queue();
            self.save_snapshot(handle);
            return true;
        }
        let _ = handle.doc.insert_queued(0, &to_insert);
        handle.publish_queue();
        false
    }

    pub(crate) fn validate_queued_proposal_snapshot(
        binding: &cielon_proto::QueuedProposalApply,
        proposals: &[cielon_proto::SessionProposal],
        current_room_head_seq: u64,
        share_frozen: bool,
    ) -> Result<(), String> {
        if share_frozen {
            return Err("frozen".into());
        }
        let Some(live) = proposals.iter().find(|p| p.id == binding.proposal_id) else {
            return Err("proposal_not_found".into());
        };
        match live.status {
            cielon_proto::ProposalStatus::Declined => return Err("proposal_declined".into()),
            cielon_proto::ProposalStatus::Applied => return Err("already_applied".into()),
            cielon_proto::ProposalStatus::Open | cielon_proto::ProposalStatus::Accepted => {}
        }
        let live_rev = live.watermark();
        if live_rev != binding.expected_rev_seq {
            return Err("stale_proposal".into());
        }
        if binding
            .reviewed_room_head_seq
            .is_some_and(|reviewed| current_room_head_seq > reviewed)
        {
            return Err("stale_base".into());
        }
        let mut my_files: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for ch in &live.changes {
            if let cielon_proto::ProposalChange::Diff { file_path, .. } = ch
                && !file_path.is_empty()
            {
                my_files.insert(file_path.as_str());
            }
        }
        let mut live_conflict_files: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        let mut live_conflict_ids: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        if !my_files.is_empty() {
            for other in proposals {
                if other.id == live.id {
                    continue;
                }
                if !matches!(
                    other.status,
                    cielon_proto::ProposalStatus::Accepted | cielon_proto::ProposalStatus::Applied
                ) {
                    continue;
                }
                let mut hit = false;
                for ch in &other.changes {
                    if let cielon_proto::ProposalChange::Diff { file_path, .. } = ch
                        && my_files.contains(file_path.as_str())
                    {
                        live_conflict_files.insert(file_path.clone());
                        hit = true;
                    }
                }
                if hit {
                    live_conflict_ids.insert(other.id.clone());
                }
            }
        }
        let ack_files: std::collections::BTreeSet<&str> = binding
            .reviewed_conflict_files
            .iter()
            .map(String::as_str)
            .collect();
        let ack_ids: std::collections::BTreeSet<&str> = binding
            .reviewed_conflict_proposal_ids
            .iter()
            .map(String::as_str)
            .collect();
        if !live_conflict_files.is_empty() {
            let files_covered = live_conflict_files
                .iter()
                .all(|f| ack_files.contains(f.as_str()));
            let ids_covered = live_conflict_ids
                .iter()
                .all(|pid| ack_ids.contains(pid.as_str()));
            if !binding.acknowledge_stale || !files_covered || !ids_covered {
                return Err("proposal_conflict".into());
            }
        }
        let base_stale = live
            .base_head_seq
            .is_some_and(|base| current_room_head_seq > base);
        if base_stale && !binding.acknowledge_stale {
            return Err("stale_base".into());
        }
        Ok(())
    }

    async fn verify_queued_proposal_apply(
        &self,
        chat_id: &str,
        binding: &cielon_proto::QueuedProposalApply,
    ) -> Result<(), EngineError> {
        let Some(org) = self.org_sync() else {
            return Err(EngineError::PermissionDenied(
                "queued proposal requires explicit re-review: org sync unavailable".into(),
            ));
        };
        let Some(share) = org.share_for(chat_id) else {
            return Err(EngineError::PermissionDenied(
                "queued proposal requires explicit re-review: shared access missing".into(),
            ));
        };
        if share.frozen {
            return Err(EngineError::PermissionDenied("frozen".into()));
        }
        if !org.has_edge() {
            return Err(EngineError::PermissionDenied(
                "queued proposal requires explicit re-review: host cannot validate against Edge"
                    .into(),
            ));
        }
        let (_head, current_room_head_seq, proposals) =
            org.fetch_proposals(chat_id, 0).await.map_err(|err| {
                EngineError::PermissionDenied(format!(
                    "queued proposal requires explicit re-review: {err}"
                ))
            })?;
        Self::validate_queued_proposal_snapshot(
            binding,
            &proposals,
            current_room_head_seq,
            share.frozen,
        )
        .map_err(EngineError::PermissionDenied)
    }

    pub fn mission_board(
        &self,
        chat_id: &str,
    ) -> Result<Option<cielon_proto::MissionBoard>, EngineError> {
        let handle = self.open(chat_id)?;
        Ok(handle.doc.try_mission_board()?)
    }

    pub fn set_mission_board(
        &self,
        chat_id: &str,
        board: &cielon_proto::MissionBoard,
    ) -> Result<(), EngineError> {
        let handle = self.open(chat_id)?;
        let prev = handle.doc.try_mission_board().ok().flatten();
        handle.doc.set_mission_board(board)?;
        if let Err(err) = self.try_persist(&handle, false) {
            match prev {
                Some(ref prev_board) => {
                    let _ = handle.doc.set_mission_board(prev_board);
                }
                None => {
                    let _ = handle.doc.clear_mission_board();
                }
            }
            return Err(err);
        }
        Ok(())
    }

    pub(crate) async fn deliver_wake(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<bool, EngineError> {
        let Some(_dispatch) = self.dispatch_guard() else {
            return Ok(false);
        };
        let Some(sessions) = self.sessions() else {
            return Ok(false);
        };
        if !self.is_host(chat_id) {
            return Err(EngineError::Other(format!("this device no longer hosts chat {chat_id}")));
        }
        let handle = self.open(chat_id)?;
        let _drain = handle.drain_lock.lock().await;
        if sessions.turn_in_flight(chat_id) {
            return Ok(false);
        }
        let item = QueuedMessage::new(message_id, text, self.inner.config.device_id.clone());
        self.dispatch_queued_inner(&handle, &item, QueueSend::NextTurn, true)
            .await?;
        Ok(true)
    }

    async fn await_earlier_prompts(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        stop_id: &str,
    ) {
        let started = tokio::time::Instant::now();
        loop {
            let bound = if sessions.turn_in_flight(&handle.chat_id) {
                std::time::Duration::from_secs(2)
            } else {
                std::time::Duration::from_secs(15)
            };
            if started.elapsed() >= bound {
                return;
            }
            let Ok(commands) = handle.doc.read_commands() else {
                return;
            };
            let Some(at) = commands.iter().position(|c| c.id == stop_id) else {
                return;
            };
            let earlier_prompt = commands[..at].iter().any(|c| {
                c.status == SessionCommandStatus::Pending
                    && matches!(
                        c.payload,
                        SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                    )
            });
            if !earlier_prompt {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn await_earlier_controls(&self, handle: &Arc<ChatDocHandle>, prompt_id: &str) {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            let Ok(commands) = handle.doc.read_commands() else {
                return;
            };
            let Some(at) = commands.iter().position(|c| c.id == prompt_id) else {
                return;
            };
            let earlier_control = {
                let executing = lock(&self.inner.executing);
                commands[..at].iter().any(|c| {
                    c.status == SessionCommandStatus::Pending
                        && !matches!(
                            c.payload,
                            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                        )
                        && executing.contains(&c.id)
                })
            };
            if !earlier_control {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    async fn interrupt_and_pause_queue(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
    ) -> Result<bool, EngineError> {
        let _drain = handle.drain_lock.lock().await;
        let delegated = sessions.stop_delegated(&handle.chat_id);
        for child in &delegated {
            crate::delegation::interrupt(self, child);
        }
        if !sessions.turn_in_flight(&handle.chat_id)
            && !sessions.holds_background_work(&handle.chat_id)
        {
            return Ok(!delegated.is_empty());
        }
        handle.queue_frozen_by_recovery.store(false, Ordering::Release);
        handle.queue_paused.store(true, Ordering::Release);
        self.cancel_held_sends(handle);
        match sessions.interrupt(&handle.chat_id).await {
            Ok(true) => Ok(true),
            Ok(false) => {
                handle.queue_paused.store(false, Ordering::Release);
                Ok(false)
            }
            Err(err) => {
                handle.queue_paused.store(false, Ordering::Release);
                Err(err)
            }
        }
    }

    fn cancel_held_sends(&self, handle: &Arc<ChatDocHandle>) {
        lock(&handle.held_sends).clear();
        lock(&handle.steered_rows).clear();
        handle.publish_queue();
    }

    async fn dispatch_queued(
        &self,
        handle: &Arc<ChatDocHandle>,
        item: &QueuedMessage,
        send: QueueSend,
    ) -> Result<(), EngineError> {
        let binding = handle.doc.queued_meta(&item.id);
        let result = self.dispatch_queued_inner(handle, item, send, false).await;
        if let Some((_, Some(cid))) = binding
            && cid.starts_with("peer-")
            && matches!(result, Ok(()) | Err(EngineError::PermissionDenied(_)))
        {
            let _ = std::fs::remove_file(self.peer_grant_path(&handle.chat_id, &cid));
        }
        result
    }

    // Re-read the host's settings on release. Check the live steer and its
    // new-turn fallback before consuming a temporary control grant.
    async fn checked_queued_driver_request(
        &self,
        handle: &ChatDocHandle,
        item: &QueuedMessage,
        send: QueueSend,
        share: &cielon_proto::ShareSummary,
        uid: &str,
    ) -> Result<cielon_proto::RunRequest, EngineError> {
        let chat_id = &handle.chat_id;
        let request = self
            .request_from_chat_row(chat_id, &item.text)
            .ok_or_else(|| EngineError::PermissionDenied("Host chat unavailable".into()))?;
        let fallback = self.harness_for_request(chat_id, &request);
        let live = self
            .sessions()
            .and_then(|s| s.live_harness(chat_id))
            .filter(|_| send == QueueSend::Steer);
        for target in live
            .into_iter()
            .filter(|id| *id != fallback)
            .chain([fallback])
        {
            if let Some((_, reason)) = self
                .provider_shared_driver_rejection(
                    chat_id,
                    Some(share),
                    Some(uid),
                    target,
                    Some(&request),
                )
                .await
            {
                let _ = handle.doc.clear_queued_meta(&item.id);
                lock(&handle.held_sends).remove(&item.id);
                return Err(EngineError::PermissionDenied(reason.unwrap_or_else(|| {
                    provider_shared_driver_tos_rejection(target).into()
                })));
            }
        }
        Ok(request)
    }

    async fn dispatch_queued_inner(
        &self,
        handle: &Arc<ChatDocHandle>,
        item: &QueuedMessage,
        send: QueueSend,
        is_wake: bool,
    ) -> Result<(), EngineError> {
        let Some(sessions) = self.sessions() else {
            return Err(EngineError::Other("sessions engine not wired".into()));
        };
        let chat_id = &handle.chat_id;
        if let Some(binding) = &item.proposal_apply {
            self.verify_queued_proposal_apply(chat_id, binding).await?;
        }
        let message_id = item.id.clone();
        let persisted_meta = handle.doc.queued_meta(&message_id);
        let auth_command_id = persisted_meta
            .as_ref()
            .and_then(|(_, cid)| cid.clone())
            .unwrap_or_else(|| message_id.clone());
        let delegated_origin = lock(&self.inner.delegated_message_origins)
            .remove(&(chat_id.clone(), message_id.clone()));
        // A wake id is free-form. Only an explicit command binding marks a
        // queue row as delegated, never the fallback message id.
        if persisted_meta
            .as_ref()
            .and_then(|(_, id)| id.as_deref())
            .is_some_and(|id| id.starts_with("delegated-"))
            && delegated_origin.is_none()
        {
            return Err(EngineError::PermissionDenied(
                "Unverified delegated message origin".into(),
            ));
        }
        let in_memory_author = handle.take_queued_author(&message_id);
        let mut queued_author = in_memory_author.clone();
        if queued_author.as_ref().and_then(|(u, _)| u.as_ref()).is_none()
            && let Some(uid) = persisted_meta.as_ref().and_then(|(u, _)| u.clone())
        {
            let name = queued_author.as_ref().and_then(|(_, n)| n.clone());
            queued_author = Some((Some(uid), name));
        }
        let share = self.org_sync().and_then(|o| o.share_for(chat_id));
        // Never promote mutable queuedMeta to a verified peer author. A
        // deferred command retains its binding until the row is consumed.
        let mut verified_peer_uid: Option<String> = None;
        if !is_wake && (message_id.starts_with("peer-") || auth_command_id.starts_with("peer-")) {
            let uid = queued_author.as_ref().and_then(|(uid, _)| uid.as_deref());
            let binding = share.as_ref().and_then(|share| {
                self.verified_peer_grant(chat_id, &auth_command_id, uid, share)
            });
            let Some((
                grant,
                cielon_doc::SessionCommandKind::Run | cielon_doc::SessionCommandKind::Steer,
            )) = binding
            else {
                return Err(EngineError::PermissionDenied("Unverified peer queue author".into()));
            };
            verified_peer_uid = Some(grant.user_id);
        }
        // A delegated item may target a private chat, or have local owner
        // metadata from a previous deferral. Always check its original share.
        let source = if let Some(origin) = delegated_origin.as_ref() {
            let source = self
                .org_sync()
                .and_then(|o| o.share_for(&origin.share_chat_id))
                .ok_or_else(|| EngineError::PermissionDenied("Shared access has ended".into()))?;
            Some((source, origin.clone()))
        } else if is_wake {
            self.shared_agent_origin(chat_id)
                .map_err(|reason| EngineError::PermissionDenied(reason.into()))?
        } else {
            None
        };
        let mut driver_request = if let Some((source, origin)) = &source {
            Some(
                self.checked_queued_driver_request(handle, item, send, source, &origin.user_id)
                    .await?,
            )
        } else {
            None
        };
        let is_local_owner = is_wake
            || (item.issued_by == self.inner.config.device_id
                && self
                    .inner
                    .store
                    .is_local_owner_command(&item.id)
                    .unwrap_or(false));
        let is_remote = !is_local_owner;
        if let Some(share_ref) = share.as_ref() {
            let _ = handle.doc.mark_was_shared();
            if share_ref.frozen {
                let _ = handle.doc.clear_queued_meta(&message_id);
                return Err(EngineError::PermissionDenied(
                    "shared session is frozen".into(),
                ));
            }
            let trusted_uid = verified_peer_uid.or_else(|| {
                in_memory_author
                    .as_ref()
                    .and_then(|(u, _)| u.clone())
            });
            let resolved_uid = if let Some(uid) = trusted_uid {
                Some(uid)
            } else if is_remote {
                let Some(author) = self
                    .lookup_verified_command_author(handle, chat_id, &auth_command_id)
                    .await
                else {
                    let _ = handle.doc.clear_queued_meta(&message_id);
                    return Err(EngineError::PermissionDenied(
                        "unverified queued command author".into(),
                    ));
                };
                if !author.role.can_drive() {
                    let _ = handle.doc.clear_queued_meta(&message_id);
                    return Err(EngineError::PermissionDenied(
                        "viewer cannot dispatch queued messages on shared session".into(),
                    ));
                }
                if matches!(
                    author.command_kind,
                    Some(cielon_proto::CommandAuthorKind::HumanOnly | cielon_proto::CommandAuthorKind::Other)
                ) {
                    let _ = handle.doc.clear_queued_meta(&message_id);
                    return Err(EngineError::PermissionDenied(
                        "command_kind_mismatch: command was not reserved for running or steering a turn".into(),
                    ));
                }
                Some(author.author_user_id)
            } else {
                None
            };
            if let Some(uid) = resolved_uid.as_deref() {
                if uid != share_ref.owner_user_id {
                    let is_permanent_driver = share_ref
                        .members
                        .iter()
                        .find(|m| m.user_id == uid)
                        .map_or(
                            share_ref.org_role == cielon_proto::OrgShareRole::Driver,
                            |member| member.role == cielon_proto::ShareRole::Driver,
                        );
                    match self
                        .checked_queued_driver_request(handle, item, send, share_ref, uid)
                        .await
                    {
                        Ok(request) => driver_request = Some(request),
                        Err(err) => {
                            self.release_viewer_reservation_on_rejection(
                                chat_id,
                                Some(uid),
                                false,
                                is_permanent_driver,
                                &auth_command_id,
                            )
                            .await;
                            return Err(err);
                        }
                    }
                    if !is_permanent_driver {
                        if !share_ref.supports_control_grants {
                            let _ = handle.doc.clear_queued_meta(&message_id);
                            return Err(EngineError::PermissionDenied(
                                "incompatible_host: host does not support temporary control grants"
                                    .into(),
                            ));
                        }
                        let Some(org) = self.org_sync().filter(|o| o.has_edge()) else {
                            let _ = handle.doc.clear_queued_meta(&message_id);
                            return Err(EngineError::PermissionDenied(
                                "control grant authorization unavailable".into(),
                            ));
                        };
                        let kind = if send == QueueSend::Steer {
                            cielon_proto::CommandAuthorKind::Steer
                        } else {
                            cielon_proto::CommandAuthorKind::Run
                        };
                        let auth = match org
                            .authorize_command_dispatch(
                                chat_id,
                                uid,
                                &auth_command_id,
                                "dispatch",
                                Some(kind),
                            )
                            .await
                        {
                            Ok(auth) => auth,
                            Err(err @ EngineError::PermissionDenied(_)) => {
                                let _ = handle.doc.clear_queued_meta(&message_id);
                                return Err(err);
                            }
                            Err(transient) => {
                                let cached_name = in_memory_author
                                    .as_ref()
                                    .filter(|(u, _)| u.as_deref() == Some(uid))
                                    .and_then(|(_, n)| n.clone());
                                handle.record_queued_author_with_command(
                                    &message_id,
                                    Some(uid.to_string()),
                                    cached_name,
                                    Some(auth_command_id.clone()),
                                );
                                if let Some(origin) = delegated_origin {
                                    self.record_delegated_message_origin(
                                        chat_id,
                                        &message_id,
                                        origin,
                                    );
                                }
                                return Err(transient);
                            }
                        };
                        if !auth.allowed {
                            let _ = handle.doc.clear_queued_meta(&message_id);
                            return Err(EngineError::PermissionDenied(
                                auth.reason
                                    .or(auth.message)
                                    .unwrap_or_else(|| "control grant is no longer active".into()),
                            ));
                        }
                    }
                }
                let resolved_name = match in_memory_author
                    .as_ref()
                    .filter(|(u, _)| u.as_deref() == Some(uid))
                    .and_then(|(_, n)| n.clone())
                {
                    Some(name) => Some(name),
                    None => match self.org_sync() {
                        Some(org) => org.resolve_member_name(uid).await,
                        None => None,
                    },
                };
                queued_author = Some((Some(uid.to_string()), resolved_name));
            } else {
                queued_author = None;
            }
        } else {
            // No active share is present. Guard against known non-owner queued work or
            // remote work on a formerly shared thread falling through into the private owner path!
            if is_local_owner {
                queued_author = in_memory_author;
            }
            let current_uid = self.org_sync().and_then(|o| o.current_user_id());
            let known_uid = queued_author.as_ref().and_then(|(u, _)| u.clone());
            let known_foreign_author = known_uid
                .as_deref()
                .is_some_and(|u| current_uid.as_deref() != Some(u));
            let known_shared = handle.doc.was_shared()
                || self
                    .org_sync()
                    .is_some_and(|o| o.was_share_removed_or_known(chat_id));
            if known_foreign_author || (is_remote && known_shared) {
                let mut verified_owner_multi_device = false;
                if !known_foreign_author && is_remote && known_shared {
                    if let Some(author) = self
                        .lookup_verified_command_author(handle, chat_id, &auth_command_id)
                        .await
                        && current_uid.as_deref() == Some(author.author_user_id.as_str())
                        && author.role == cielon_proto::ShareRole::Owner
                    {
                        verified_owner_multi_device = true;
                    }
                }
                if !verified_owner_multi_device {
                    let transient_outage = self.org_sync().is_some_and(|org| {
                        matches!(
                            org.shares_feed_state(),
                            cielon_proto::SubscriptionState::Loading
                                | cielon_proto::SubscriptionState::Disconnected
                        ) && !org.is_share_explicitly_removed(chat_id)
                    });
                    if transient_outage {
                        handle.record_queued_author_with_command(
                            &message_id,
                            queued_author.as_ref().and_then(|(u, _)| u.clone()),
                            queued_author.as_ref().and_then(|(_, n)| n.clone()),
                            Some(auth_command_id.clone()),
                        );
                        if let Some(origin) = delegated_origin {
                            self.record_delegated_message_origin(chat_id, &message_id, origin);
                        }
                        return Err(EngineError::Other(
                            "shared access verification temporarily unavailable".into(),
                        ));
                    }
                    let _ = handle.doc.clear_queued_meta(&message_id);
                    return Err(EngineError::PermissionDenied(
                        "shared access has ended".into(),
                    ));
                }
            }
        }
        if !self.missing_row_attachments(item).is_empty() {
            handle.record_queued_author_with_command(
                &message_id,
                queued_author.as_ref().and_then(|(u, _)| u.clone()),
                queued_author.as_ref().and_then(|(_, n)| n.clone()),
                Some(auth_command_id),
            );
            if let Some(origin) = delegated_origin {
                self.record_delegated_message_origin(chat_id, &message_id, origin);
            }
            return Err(EngineError::Other(
                "this message's images are still uploading".into(),
            ));
        }
        let mut attachments = item.attachments.clone();
        let held = lock(&handle.held_sends).remove(&item.id);
        let driver = driver_request.is_some();
        let config = item.config.as_ref().filter(|_| !driver);
        if driver {
            if let Some(held) = held.as_ref() {
                attachments.clone_from(&held.attachments);
            } else {
                attachments.retain(|path| crate::uploads::is_pending_ref(path));
            }
        }
        let turn_author_for_dispatch: Option<(Option<&str>, Option<&str>)> = if is_wake {
            None
        } else if let Some(origin) = delegated_origin.as_ref() {
            Some((
                Some(origin.user_id.as_str()),
                Some(origin.share_chat_id.as_str()),
            ))
        } else if let Some(uid) = queued_author.as_ref().and_then(|(u, _)| u.as_deref()) {
            Some((Some(uid), None))
        } else if let Some(share_ref) = share.as_ref() {
            Some((Some(share_ref.owner_user_id.as_str()), None))
        } else {
            Some((None, None))
        };
        let raw_prompt = if held.is_some() {
            item.text.clone()
        } else {
            queued_message_prompt(&item.text, &attachments)
        };
        let mut resolved_prompt = raw_prompt;
        self.resolve_attachment_refs(&mut resolved_prompt, &mut attachments);
        let human_ctx = Self::collect_pending_human_context(handle);
        if let Some((uid, name)) = &queued_author {
            if let Err(err) = handle.write_user_message_with_author(
                &message_id,
                &resolved_prompt,
                item.issued_at.min(now_ms()),
                uid.as_deref(),
                name.as_deref(),
            ) {
                tracing::warn!(chat = %chat_id, error = %err, "queued author canonical write failed");
            }
        }
        let is_shared_multi = Self::is_shared_multi_participant(
            handle,
            share.as_ref(),
            queued_author.as_ref().and_then(|(u, _)| u.as_deref()),
        );
        let speaker = queued_author
            .as_ref()
            .and_then(|(u, n)| n.clone().or_else(|| u.clone()));
        let prompt = Self::prepend_human_context(
            &Self::format_speaker_prompt(&resolved_prompt, speaker.as_deref(), is_shared_multi),
            human_ctx.as_deref(),
        );
        if send == QueueSend::Steer
            && config.is_none_or(|cfg| sessions.live_run_matches_config(chat_id, cfg))
        {
            let prev_author = turn_author_for_dispatch.map(|(uid, origin_chat)| {
                let prev = self.snapshot_turn_author(chat_id);
                self.record_turn_author(chat_id, uid, origin_chat);
                prev
            });
            match sessions
                .steer_now(
                    chat_id,
                    &prompt,
                    attachments.clone(),
                    Some(message_id.clone()),
                    now_ms(),
                )
                .await
            {
                Ok(SteerOutcome::Accepted) => {
                    let _ = handle.doc.clear_queued_meta(&message_id);
                    return Ok(());
                }
                Ok(SteerOutcome::DeferredByUpdate) => {
                    if let Some(prev) = prev_author {
                        self.restore_turn_author(chat_id, prev);
                    }
                    handle.record_queued_author_with_command(
                        &message_id,
                        queued_author.as_ref().and_then(|(u, _)| u.clone()),
                        queued_author.as_ref().and_then(|(_, n)| n.clone()),
                        Some(auth_command_id),
                    );
                    if let Some(origin) = delegated_origin {
                        self.record_delegated_message_origin(chat_id, &message_id, origin);
                    }
                    return Err(EngineError::Other(
                        "agent update pending; the message remains queued".into(),
                    ));
                }
                Ok(SteerOutcome::NotSteerable) => {
                    if let Some(prev) = prev_author {
                        self.restore_turn_author(chat_id, prev);
                    }
                }
                Err(err) => {
                    if let Some(prev) = prev_author {
                        self.restore_turn_author(chat_id, prev);
                    }
                    return Err(err);
                }
            }
        }
        if send == QueueSend::Interrupt && sessions.turn_in_flight(chat_id) {
            sessions.stop_turn(chat_id).await?;
        }
        let previous = sessions.last_request(chat_id);
        let request = driver_request.or(held).or_else(|| {
            self.request_from_chat_row(chat_id, &prompt)
                .map(|mut current| {
                    if let Some(previous) = &previous {
                        current.auto_approve = previous.auto_approve;
                        current.worktree = previous.worktree.clone();
                    }
                    current
                })
                .or(previous)
        });
        let Some(mut request) = request else {
            return Err(EngineError::Other(
                "no live run and no prior run config".into(),
            ));
        };
        if let Some(cfg) = config {
            request.harness = Some(cfg.harness);
            request.model = cfg.model.clone();
            request.reasoning = cfg.reasoning;
            request.model_options = cfg.model_options.clone();
        }
        request.prompt = prompt;
        request.resume = None;
        request.attachments = attachments;
        let harness = self.harness_for_request(chat_id, &request);
        if let Some((uid, origin_chat)) = turn_author_for_dispatch {
            self.record_turn_author(chat_id, uid, origin_chat);
        }
        self.dispatch_with_source_context(&sessions, chat_id, harness, request, Some(message_id.clone()))
            .await?;
        let _ = handle.doc.clear_queued_meta(&message_id);
        if let Some(cfg) = config
            && let Some(ws) = self.workspace()
        {
            let mut updated = ws.chat_config(chat_id).unwrap_or_else(|| cfg.clone());
            updated.harness = cfg.harness;
            updated.model = cfg.model.clone();
            updated.reasoning = cfg.reasoning;
            updated.model_options = cfg.model_options.clone();
            if let Err(err) = ws.set_chat_config(chat_id, &updated) {
                tracing::warn!(chat = %chat_id, error = %err, "queued row chat config update failed");
            }
        }
        Ok(())
    }

    pub(crate) fn is_non_owner_local_share(&self, chat_id: &str) -> bool {
        self.org_sync()
            .and_then(|o| o.share_for(chat_id))
            .is_some_and(|s| {
                s.role != cielon_proto::ShareRole::Owner
                    && s.host_kind == cielon_proto::SessionHostKind::Local
            })
    }

    fn nudge_remote_host(&self, chat_id: &str) {
        if self.inner.config.edge.is_none()
            || self.remote_host_for(chat_id).is_none()
            || self.is_non_owner_local_share(chat_id)
        {
            return;
        }
        if let Err(err) = self.inner.store.schedule_sync_job(chat_id, "remote-wake") {
            tracing::warn!(chat = %chat_id, %err, "remote host wake persistence failed");
        }
    }

    pub(crate) fn remote_host_for(&self, chat_id: &str) -> Option<String> {
        if let Some(workspace) = self.workspace()
            && let Ok(Some(chat)) = workspace.chat(chat_id)
        {
            return (chat.device_id != self.inner.config.device_id).then_some(chat.device_id);
        }
        let share = self.org_sync()?.share_for(chat_id)?;
        (!share.host_device_id.is_empty() && share.host_device_id != self.inner.config.device_id)
            .then_some(share.host_device_id)
    }

    fn spawn_command_delivery(
        &self,
        chat_id: &str,
        entry: SessionCommandEntry,
        transfers: Vec<crate::uploads::AttachmentTransfer>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let host = self.clone();
        let chat = chat_id.to_string();
        self.spawn_worker_on(&runtime, async move {
            let Some(target) = host.remote_host_for(&chat) else {
                return;
            };
            if let Some(org) = host.org_sync()
                && org.share_for(&chat).is_some()
                && org.has_edge()
                && let Err(err) = org
                    .record_command_author(
                        &chat,
                        &entry.id,
                        Some(Self::command_author_kind(&entry.payload)),
                    )
                    .await
            {
                tracing::debug!(chat = %chat, command = %entry.id, error = %err, "command author REST registration failed");
            }
            // Edge hard-blocks direct DeviceRoom peer RPC to non-owner
            // local-host shared sessions; the command is already persisted in
            // the CRDT doc and chat2 wakes the local host server-side.
            if host.is_non_owner_local_share(&chat) {
                return;
            }
            if !transfers.is_empty() && !host.deliver_attachments(&chat, &transfers).await {
                return;
            }
            let mut wake = cielon_sync::wake::subscribe();
            let mut online = cielon_sync::wake::subscribe_online();
            let give_up = tokio::time::Instant::now() + RELAY_GIVE_UP;
            let grace_end = tokio::time::Instant::now() + ROWS_GRACE;
            while tokio::time::Instant::now() < grace_end {
                if host.rows_flushed(&chat) {
                    return;
                }
                tokio::time::sleep(ROWS_POLL).await;
            }
            let mut backoff = RELAY_BACKOFF_BASE;
            loop {
                if host.rows_flushed(&chat) {
                    return;
                }
                match host.relay_command(&target, &chat, &entry).await {
                    Ok(outcome) => {
                        tracing::info!(chat = %chat, device = %target, command = %entry.id,
                            outcome, "command delivered via peer relay");
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(chat = %chat, device = %target, error = %err,
                            backoff_ms = backoff.as_millis() as u64,
                            "peer-relay delivery retrying");
                    }
                }
                if tokio::time::Instant::now() >= give_up {
                    tracing::warn!(chat = %chat, command = %entry.id,
                        "peer-relay delivery gave up; command remains queued in the doc");
                    return;
                }
                while wake.try_recv().is_ok() {}
                while online.try_recv().is_ok() {}
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = wake.recv() => {}
                    _ = online.recv() => {}
                }
                backoff = (backoff * 2).min(RELAY_BACKOFF_CAP);
            }
        });
    }

    async fn deliver_attachments(
        &self,
        chat: &str,
        transfers: &[crate::uploads::AttachmentTransfer],
    ) -> bool {
        if self.is_non_owner_local_share(chat) {
            return false;
        }
        let mut wake = cielon_sync::wake::subscribe();
        let mut online = cielon_sync::wake::subscribe_online();
        let mut backoff = TRANSFER_BACKOFF_BASE;
        let deadline = tokio::time::Instant::now() + ATTACHMENT_WAIT_MAX;
        loop {
            if self.is_non_owner_local_share(chat) {
                return false;
            }
            let Some(target) = self.remote_host_for(chat) else {
                return true;
            };
            match self.push_attachments(chat, &target, transfers).await {
                Ok(()) => {
                    tracing::info!(chat = %chat, device = %target,
                        count = transfers.len(), "queued attachments delivered");
                    self.nudge_remote_host(chat);
                    return true;
                }
                Err(TransferError::Permanent(err)) => {
                    tracing::warn!(chat = %chat, device = %target, error = %err,
                        "queued attachment transfer failed permanently");
                    return false;
                }
                Err(TransferError::Transient(err)) => {
                    tracing::warn!(chat = %chat, device = %target, error = %err,
                        backoff_ms = backoff.as_millis() as u64,
                        "queued attachment transfer retrying");
                }
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(chat = %chat, "queued attachment transfer gave up (wait cap)");
                return false;
            }
            while wake.try_recv().is_ok() {}
            while online.try_recv().is_ok() {}
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = wake.recv() => {}
                _ = online.recv() => {}
            }
            backoff = (backoff * 2).min(TRANSFER_BACKOFF_CAP);
        }
    }

    fn rows_flushed(&self, chat_id: &str) -> bool {
        let handle = lock(&self.inner.handles).get(chat_id).cloned();
        handle
            .and_then(|h| lock(&h.chat2).as_ref().map(|c| c.stats()))
            .is_some_and(|s| s.connected && s.pending_pushes == 0)
    }

    async fn relay_command(
        &self,
        target: &str,
        chat_id: &str,
        entry: &SessionCommandEntry,
    ) -> Result<&'static str, String> {
        if self.is_non_owner_local_share(chat_id) {
            return Err("direct device-room relay is disabled for local shared sessions".into());
        }
        let shared_driver = self
            .org_sync()
            .and_then(|o| o.share_for(chat_id))
            .is_some_and(|s| s.role != cielon_proto::ShareRole::Owner);
        if !shared_driver {
            let supported = self
                .workspace()
                .and_then(|ws| ws.read_devices().ok())
                .into_iter()
                .flatten()
                .find(|d| d.id == target)
                .and_then(|d| d.version.as_deref().and_then(cielon_proto::version_triple))
                .is_some_and(|v| v >= RELAY_MIN_VERSION);
            if !supported {
                return Err("host does not support relay delivery (version gate)".into());
            }
        }
        let links = self
            .inner
            .links
            .get()
            .ok_or_else(|| "peer links not wired".to_string())?;
        let dial_chat = shared_driver.then_some(chat_id);
        let client = links
            .client_for_chat(target, dial_chat)
            .await
            .map_err(|e| format!("peer link: {e}"))?;
        let params = serde_json::json!({ "chatId": chat_id, "entry": entry });
        let call = client.call(cielon_rpc::methods::RELAY_COMMAND, params);
        match tokio::time::timeout(RELAY_CALL_TIMEOUT, call).await {
            Err(_) => {
                links.invalidate_chat(target, dial_chat);
                Err("relay call timed out; peer link suspect".into())
            }
            Ok(Err(cielon_rpc::RpcError::Failed(err))) => Err(format!("host refused: {err}")),
            Ok(Err(cielon_rpc::RpcError::PermissionDenied(err))) => {
                links.invalidate_chat(target, dial_chat);
                Err(format!("host denied: {err}"))
            }
            Ok(Err(err)) => {
                links.invalidate_chat(target, dial_chat);
                Err(format!("relay call failed: {err}"))
            }
            Ok(Ok(reply)) => Ok(match reply.get("outcome").and_then(|v| v.as_str()) {
                Some("executed") => "executed",
                Some("duplicate") => "duplicate",
                Some("expired") => "expired",
                Some("superseded") => "superseded",
                _ => "accepted",
            }),
        }
    }

    pub fn retry_delivery(&self, chat_id: &str) -> Result<(), EngineError> {
        self.retry_delivery_within(chat_id, 0)
    }

    pub fn restart_waiting_clocks(&self, chat_id: &str) -> Result<(), EngineError> {
        let known = self
            .workspace()
            .and_then(|w| w.chat(chat_id).ok().flatten())
            .is_some();
        if !known {
            return Ok(());
        }
        self.retry_delivery_within(chat_id, WAKE_BOOT_MARGIN_MS)
    }

    fn retry_delivery_within(&self, chat_id: &str, ending_within: i64) -> Result<(), EngineError> {
        let handle = self.open(chat_id)?;
        if let Some(chat2) = lock(&handle.chat2).as_ref() {
            chat2.redial();
        }
        let held_messages = self.held_message_ids(chat_id);
        if held_messages.is_empty() {
            self.nudge_remote_host(chat_id);
        }
        self.retry_held_sends(chat_id)?;
        let peer_transfers = self.peer_transfers_needed(chat_id);
        let commands = handle.doc.read_commands()?;
        let ends_by = now_ms() + ending_within;
        let ending = |c: &SessionCommandEntry| {
            c.status == SessionCommandStatus::Pending && c.effective_expiry() <= ends_by
        };
        let pending: Vec<SessionCommandEntry> = commands
            .iter()
            .filter(|c| {
                c.status == SessionCommandStatus::Pending
                    && !ending(c)
                    && !self.inner.store.is_processed(&c.id).unwrap_or(false)
            })
            .cloned()
            .collect();
        for entry in pending {
            let transfers = if peer_transfers {
                command_transfers(&entry)
            } else {
                Vec::new()
            };
            self.spawn_command_delivery(chat_id, entry, transfers);
        }
        let messages = handle.doc.read_entries_shared().unwrap_or_default();
        let message_landed = |mid: &str| messages.iter().any(|m| m.id == mid);
        let mut latest_dead: HashMap<String, &SessionCommandEntry> = HashMap::new();
        // Private chats may retry a send from another device of the same
        // owner. On shared chats, reissuing that way could change its author.
        let shared = handle.doc.was_shared()
            || self.org_sync().is_some_and(|org| {
                org.share_for(chat_id).is_some() || org.was_share_removed_or_known(chat_id)
            });
        for c in &commands {
            if (shared
                && (c.issued_by != self.device_id()
                    || !self
                        .inner
                        .store
                        .is_local_owner_command(&c.id)
                        .unwrap_or(false)))
                || c.id.starts_with("peer-")
                || c.id.starts_with("delegated-")
                || c.author_user_id.is_some()
            {
                continue;
            }
            let Some(mid) = (match &c.payload {
                SessionCommandPayload::Run { message_id, .. } => Some(message_id.as_str()),
                SessionCommandPayload::Steer { message_id, .. } => message_id.as_deref(),
                _ => None,
            }) else {
                continue;
            };
            if message_landed(mid) || held_messages.iter().any(|held| held == mid) {
                continue;
            }
            let dead = match c.status {
                SessionCommandStatus::Rejected | SessionCommandStatus::Expired => true,
                SessionCommandStatus::Pending if ending(c) => {
                    !lock(&self.inner.executing).contains(&c.id)
                }
                SessionCommandStatus::Pending => {
                    self.inner.store.is_processed(&c.id).unwrap_or(false)
                        && !lock(&self.inner.executing).contains(&c.id)
                }
                _ => false,
            };
            if !dead {
                continue;
            }
            let live_attempt = commands.iter().any(|o| {
                o.id != c.id
                    && o.status == SessionCommandStatus::Pending
                    && !ending(o)
                    && !self.inner.store.is_processed(&o.id).unwrap_or(false)
                    && match (&o.payload, &c.payload) {
                        (
                            SessionCommandPayload::Run { message_id: a, .. },
                            SessionCommandPayload::Run { message_id: b, .. },
                        ) => a == b,
                        (
                            SessionCommandPayload::Steer { message_id: a, .. },
                            SessionCommandPayload::Steer { message_id: b, .. },
                        ) => a == b,
                        _ => false,
                    }
            });
            if live_attempt {
                continue;
            }
            match latest_dead.entry(mid.to_string()) {
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    if c.issued_at > slot.get().issued_at {
                        slot.insert(c);
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(c);
                }
            }
        }
        for old in latest_dead.values() {
            if old.status == SessionCommandStatus::Pending {
                let why = if ending(old) {
                    "its time ran out while it waited — superseded by retry"
                } else {
                    "interrupted before completion — superseded by retry"
                };
                self.resolve_command(&handle, &old.id, SessionCommandStatus::Rejected, Some(why));
            }
            let now = now_ms();
            let reissue = SessionCommandEntry {
                id: new_id(),
                payload: old.payload.clone(),
                issued_by: self.inner.config.device_id.clone(),
                issued_at: now,
                based_on: messages.last().map(|m| CommandBasedOn {
                    turn_id: Some(m.id.clone()),
                    frontier: None,
                }),
                expires_at: Some(now + self.command_ttl(chat_id)),
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: None,
                verified_by_edge: None,
            };
            tracing::info!(chat = %chat_id, old = %old.id, new = %reissue.id,
                "retry re-issues a dead send attempt");
            if self.queue_peer().is_none()
                && (!shared
                    || self
                        .inner
                        .store
                        .is_local_owner_command(&old.id)
                        .unwrap_or(false))
            {
                self.inner
                    .store
                    .record_local_owner_command(&reissue.id, now)?;
            }
            let transfers = command_transfers(&reissue);
            if self.hold_reissue(chat_id, &reissue, &transfers)? {
                continue;
            }
            handle.doc.queue_command(&reissue)?;
            self.spawn_command_delivery(chat_id, reissue, transfers);
        }
        if tokio::runtime::Handle::try_current().is_ok() {
            let host = self.clone();
            let handle = handle.clone();
            self.spawn_worker(async move { host.drain_commands(&handle).await });
        }
        Ok(())
    }

    pub async fn ingest_relayed_command(
        &self,
        chat_id: &str,
        mut entry: SessionCommandEntry,
    ) -> Result<&'static str, EngineError> {
        let Some(_dispatch) = self.dispatch_guard() else {
            return Err(EngineError::Other("engine work held".into()));
        };
        self.ensure_writable(chat_id)?;
        if !self.is_host(chat_id) {
            return Err(EngineError::Other("not chat host".into()));
        }
        if let Some((device, grant)) = self.queue_peer() {
            // Keep the verified issuer through any deferred delivery. The
            // relay still requires a matching Edge author for the command.
            entry.issued_by = device;
            entry.author_user_id = Some(grant.user_id);
            entry.verified_by_edge = None;
        }
        let handle = self.open(chat_id)?;
        let missing = self.missing_attachments(&entry);
        if !missing.is_empty() {
            self.fetch_from_store(chat_id, &missing);
            return Err(EngineError::Other("attachments not landed yet".into()));
        }
        let sessions = self
            .sessions()
            .ok_or_else(|| EngineError::Other("executor unavailable".into()))?;
        let _prompt_guard = if matches!(
            entry.payload,
            SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
        ) {
            Some(handle.command_drain_lock.lock().await)
        } else {
            None
        };
        let commands = handle.doc.read_commands()?;
        let disposition = {
            let messages = handle.doc.read_entries_shared().unwrap_or_default();
            let (current_turn_id, turn_is_past) =
                interrupt_turn_context(&entry, &commands, &messages);
            let is_processed = |id: &str| match self.inner.store.is_processed(id) {
                Ok(processed) => processed,
                Err(err) => {
                    tracing::error!(
                        chat = %chat_id,
                        command = %id,
                        error = %err,
                        "processed-ledger read failed; failing closed"
                    );
                    true
                }
            };
            evaluate_command(
                &entry,
                &EvaluationContext {
                    is_processed: &is_processed,
                    now_ms: now_ms(),
                    entries: &commands,
                    current_turn_id,
                    turn_is_past: &turn_is_past,
                },
            )
        };
        if matches!(disposition, CommandDisposition::Skip) {
            return Ok("duplicate");
        }
        let Some(_executing) = ExecutingGuard::acquire(&self.inner.executing, entry.id.clone())
        else {
            return Ok("duplicate");
        };
        let marked = self.inner.store.mark_processed(&entry.id);
        match marked {
            Err(err) => Err(err.into()),
            Ok(false) => Ok("duplicate"),
            Ok(true) => match disposition {
                CommandDisposition::Skip => Ok("duplicate"),
                CommandDisposition::Expired => {
                    self.record_relayed_outcome(
                        &handle,
                        &entry.id,
                        SessionCommandStatus::Expired,
                        None,
                    );
                    Ok("expired")
                }
                CommandDisposition::Superseded => {
                    self.record_relayed_outcome(
                        &handle,
                        &entry.id,
                        SessionCommandStatus::Superseded,
                        None,
                    );
                    Ok("superseded")
                }
                CommandDisposition::Execute => match {
                    if _prompt_guard.is_some() {
                        self.await_earlier_controls(&handle, &entry.id).await;
                    }
                    self.execute(&sessions, &handle, &entry).await
                } {
                    Ok((status, resolution)) => {
                        self.record_relayed_outcome(
                            &handle,
                            &entry.id,
                            status,
                            resolution.as_deref(),
                        );
                        Ok("executed")
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        self.record_relayed_outcome(
                            &handle,
                            &entry.id,
                            SessionCommandStatus::Rejected,
                            Some(msg.as_str()),
                        );
                        Err(err)
                    }
                },
            },
        }
    }

    async fn push_attachments(
        &self,
        chat_id: &str,
        target: &str,
        transfers: &[crate::uploads::AttachmentTransfer],
    ) -> Result<(), TransferError> {
        use TransferError::{Permanent, Transient};
        let Some(links) = self.inner.links.get() else {
            return Err(Permanent("peer links not wired".into()));
        };
        let Some(uploads) = self.inner.uploads.get() else {
            return Err(Permanent("uploads not wired".into()));
        };
        let shared_driver = self
            .org_sync()
            .and_then(|o| o.share_for(chat_id))
            .is_some_and(|s| s.role != cielon_proto::ShareRole::Owner);
        let dial_chat = shared_driver.then_some(chat_id);
        let client = links
            .client_for_chat(target, dial_chat)
            .await
            .map_err(|e| Transient(format!("peer link: {e}")))?;
        for transfer in transfers {
            let source = uploads.pending_target(&transfer.upload_id, &transfer.file_name);
            let bytes = tokio::fs::read(&source)
                .await
                .map_err(|e| Permanent(format!("staged attachment missing: {e}")))?;
            let total = bytes.len() as u64;
            self.transfer_progress_set(&transfer.upload_id, &transfer.file_name, 0, total);
            let _progress = TransferProgressGuard {
                host: self,
                upload_id: &transfer.upload_id,
            };
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let mut start = 0usize;
            let mut seq = 0u64;
            loop {
                let end = (start + TRANSFER_CHUNK_B64).min(b64.len());
                let params = serde_json::json!({
                    "uploadId": transfer.upload_id, "seq": seq, "data": &b64[start..end],
                });
                let call = client.call(cielon_rpc::methods::UPLOAD_CHUNK, params);
                match tokio::time::timeout(TRANSFER_CHUNK_TIMEOUT, call).await {
                    Err(_) => {
                        links.invalidate_chat(target, dial_chat);
                        return Err(Transient("chunk push timed out; peer link suspect".into()));
                    }
                    Ok(Err(cielon_rpc::RpcError::Failed(err))) => {
                        return Err(Permanent(format!("host refused chunk: {err}")));
                    }
                    Ok(Err(err)) => {
                        links.invalidate_chat(target, dial_chat);
                        return Err(Transient(format!("chunk push failed: {err}")));
                    }
                    Ok(Ok(_)) => {}
                }
                start = end;
                seq += 1;
                let done = ((start as u64) * 3 / 4).min(total);
                self.transfer_progress_set(&transfer.upload_id, &transfer.file_name, done, total);
                if start >= b64.len() {
                    break;
                }
            }
            let params = serde_json::json!({
                "uploadId": transfer.upload_id, "fileName": transfer.file_name,
            });
            let call = client.call(cielon_rpc::methods::UPLOAD_COMMIT, params);
            match tokio::time::timeout(TRANSFER_COMMIT_TIMEOUT, call).await {
                Err(_) => {
                    links.invalidate_chat(target, dial_chat);
                    return Err(Transient("commit timed out; peer link suspect".into()));
                }
                Ok(Err(cielon_rpc::RpcError::Failed(err))) => {
                    return Err(Permanent(format!("host refused commit: {err}")));
                }
                Ok(Err(err)) => {
                    links.invalidate_chat(target, dial_chat);
                    return Err(Transient(format!("commit failed: {err}")));
                }
                Ok(Ok(_)) => {}
            }
        }
        Ok(())
    }

    pub fn upload_tool_sidecar(&self, chat_id: &str, payload: cielon_doc::SidecarPayload) {
        self.enqueue_tool_sidecar(chat_id, payload, false);
    }

    pub fn upload_tool_sidecar_durable(&self, chat_id: &str, payload: cielon_doc::SidecarPayload) {
        self.enqueue_tool_sidecar(chat_id, payload, true);
    }

    fn enqueue_tool_sidecar(
        &self,
        chat_id: &str,
        payload: cielon_doc::SidecarPayload,
        durable: bool,
    ) {
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        let mut items: Vec<(String, String, &'static str, Vec<u8>)> = Vec::new();
        if let Some(output) = payload.output {
            items.push((
                format!("{chat_id}/{}", payload.part_id),
                payload.part_id.clone(),
                "text/plain; charset=utf-8",
                output.into_bytes(),
            ));
        }
        if let Some(diff) = &payload.diff
            && let Ok(json) = serde_json::to_vec(diff)
        {
            let diff_part = format!("{}.diff", payload.part_id);
            items.push((
                format!("{chat_id}/{diff_part}"),
                diff_part,
                "application/json",
                json,
            ));
        }
        for (blob_key, part_id, content_type, raw_body) in items {
            let Some((body, is_tombstone)) =
                bound_sidecar_body(&part_id, content_type, raw_body, durable)
            else {
                continue;
            };
            let rev = match self.inner.store.next_sidecar_rev(
                &blob_key,
                chat_id,
                &part_id,
                content_type,
                durable.then_some(body.as_slice()),
            ) {
                Ok(rev) => rev,
                Err(err) => {
                    tracing::warn!(blob_key, error = %err, "failed to persist sidecar revision");
                    continue;
                }
            };
            let url = format!(
                "{}/blob/{}/{}",
                edge.url.trim_end_matches('/'),
                chat_id,
                encode_part_segment(&part_id)
            );
            self.enqueue_sidecar_item(
                blob_key,
                QueuedSidecarUpload {
                    url,
                    part_id,
                    content_type: content_type.to_owned(),
                    rev,
                    body,
                    durable,
                    is_tombstone,
                },
            );
        }
    }

    fn resume_pending_sidecar_corrections(&self) {
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        let pending = match self.inner.store.list_pending_sidecar_corrections() {
            Ok(rows) if !rows.is_empty() => rows,
            Ok(_) => return,
            Err(err) => {
                tracing::warn!(error = %err, "failed to load pending sidecar corrections");
                return;
            }
        };
        for row in pending {
            let Some((body, is_tombstone)) =
                bound_sidecar_body(&row.part_id, &row.content_type, row.body, true)
            else {
                continue;
            };
            let url = format!(
                "{}/blob/{}/{}",
                edge.url.trim_end_matches('/'),
                row.chat_id,
                encode_part_segment(&row.part_id)
            );
            self.enqueue_sidecar_item(
                row.blob_key,
                QueuedSidecarUpload {
                    url,
                    part_id: row.part_id,
                    content_type: row.content_type,
                    rev: row.rev,
                    body,
                    durable: true,
                    is_tombstone,
                },
            );
        }
    }

    fn enqueue_sidecar_item(&self, blob_key: String, item: QueuedSidecarUpload) {
        let Some(edge) = self.inner.config.edge.clone() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (should_spawn, wake) = {
            let mut queues = lock(&self.inner.sidecar_queue);
            let slot = queues.entry(blob_key.clone()).or_default();
            let replace = slot.pending.as_ref().is_none_or(|cur| {
                if cur.durable && !item.durable {
                    false
                } else {
                    item.rev > cur.rev || (item.rev == cur.rev && item.durable)
                }
            });
            if replace {
                slot.pending = Some(item);
            }
            let wake = slot.wake.clone();
            if slot.running {
                (false, wake)
            } else {
                slot.running = true;
                (true, wake)
            }
        };
        wake.notify_one();
        if !should_spawn {
            return;
        }
        let inner = self.inner.clone();
        self.spawn_worker_on(&runtime, async move {
            enum UploadResult {
                Acked,
                RetryTransient,
                RetryWithTombstone,
                TerminalDrop,
            }

            let mut current: Option<QueuedSidecarUpload> = None;
            let mut backoff = std::time::Duration::from_millis(100);
            loop {
                let mut next = {
                    let mut queues = lock(&inner.sidecar_queue);
                    let newer = queues.get_mut(&blob_key).and_then(|slot| {
                        let take = match (&current, &slot.pending) {
                            (Some(cur), Some(pend)) => {
                                pend.rev > cur.rev && (!cur.durable || pend.durable)
                            }
                            (None, Some(_)) => true,
                            _ => false,
                        };
                        if take { slot.pending.take() } else { None }
                    });
                    if let Some(item) = newer {
                        backoff = std::time::Duration::from_millis(100);
                        item
                    } else if let Some(retry) = current.take() {
                        retry
                    } else {
                        if let Some(slot) = queues.get_mut(&blob_key) {
                            slot.running = false;
                            if slot.pending.is_none() {
                                queues.remove(&blob_key);
                            }
                        }
                        break;
                    }
                };

                let outcome = match edge.bearer().await {
                    Ok(bearer) => {
                        let sent = inner
                            .http
                            .put(&next.url)
                            .bearer_auth(&bearer)
                            .header("content-type", &next.content_type)
                            .header("x-zeron-blob-rev", next.rev.to_string())
                            .body(next.body.clone())
                            .send()
                            .await;
                        match sent {
                            Ok(res) if res.status().is_success() => UploadResult::Acked,
                            Ok(res) if res.status() == reqwest::StatusCode::CONFLICT => {
                                let verified_superseded = match res.json::<serde_json::Value>().await
                                {
                                    Ok(val) => {
                                        val.get("stale").and_then(serde_json::Value::as_bool)
                                            == Some(true)
                                            && val
                                                .get("currentRev")
                                                .and_then(serde_json::Value::as_str)
                                                .and_then(|s| s.parse::<u64>().ok())
                                                .is_some_and(|cur| cur >= next.rev)
                                    }
                                    Err(_) => false,
                                };
                                if verified_superseded {
                                    UploadResult::Acked
                                } else {
                                    tracing::warn!(
                                        url = %next.url,
                                        rev = next.rev,
                                        durable = next.durable,
                                        "tool sidecar upload returned unverified 409; retrying"
                                    );
                                    UploadResult::RetryTransient
                                }
                            }
                            Ok(res) if res.status() == reqwest::StatusCode::PAYLOAD_TOO_LARGE => {
                                if next.durable && !next.is_tombstone {
                                    tracing::warn!(
                                        url = %next.url,
                                        rev = next.rev,
                                        "tool sidecar upload rejected 413; falling back to bounded tombstone"
                                    );
                                    UploadResult::RetryWithTombstone
                                } else {
                                    tracing::error!(
                                        url = %next.url,
                                        rev = next.rev,
                                        durable = next.durable,
                                        "tool sidecar upload permanently rejected with 413; dropping"
                                    );
                                    UploadResult::TerminalDrop
                                }
                            }
                            Ok(res)
                                if res.status().is_client_error()
                                    && !matches!(
                                        res.status(),
                                        reqwest::StatusCode::UNAUTHORIZED
                                            | reqwest::StatusCode::FORBIDDEN
                                            | reqwest::StatusCode::REQUEST_TIMEOUT
                                            | reqwest::StatusCode::TOO_MANY_REQUESTS
                                    ) =>
                            {
                                tracing::error!(
                                    url = %next.url,
                                    rev = next.rev,
                                    status = res.status().as_u16(),
                                    durable = next.durable,
                                    "tool sidecar upload permanently rejected; dropping"
                                );
                                UploadResult::TerminalDrop
                            }
                            Ok(res) => {
                                tracing::warn!(
                                    url = %next.url,
                                    rev = next.rev,
                                    status = res.status().as_u16(),
                                    durable = next.durable,
                                    "tool sidecar upload rejected transiently"
                                );
                                UploadResult::RetryTransient
                            }
                            Err(err) => {
                                let err = describe_http_error(err);
                                tracing::warn!(
                                    url = %next.url,
                                    rev = next.rev,
                                    error = %err,
                                    durable = next.durable,
                                    "tool sidecar upload failed"
                                );
                                UploadResult::RetryTransient
                            }
                        }
                    }
                    Err(_) => UploadResult::RetryTransient,
                };

                match outcome {
                    UploadResult::Acked | UploadResult::TerminalDrop => {
                        if next.durable {
                            let _ = inner.store.ack_sidecar_correction(&blob_key, next.rev);
                        }
                        backoff = std::time::Duration::from_millis(100);
                        continue;
                    }
                    UploadResult::RetryWithTombstone => {
                        next.body = sidecar_tombstone_body(&next.part_id, &next.content_type);
                        next.is_tombstone = true;
                        current = Some(next);
                        continue;
                    }
                    UploadResult::RetryTransient => {
                        if !next.durable {
                            continue;
                        }
                    }
                }
                current = Some(next);
                tokio::select! {
                    biased;
                    _ = inner.shutdown.cancelled() => {
                        let mut queues = lock(&inner.sidecar_queue);
                        if let Some(slot) = queues.get_mut(&blob_key) {
                            slot.running = false;
                            if slot.pending.is_none() {
                                queues.remove(&blob_key);
                            }
                        }
                        break;
                    }
                    _ = wake.notified() => {}
                    _ = tokio::time::sleep(backoff) => {
                        backoff = (backoff * 2).min(std::time::Duration::from_secs(30));
                    }
                }
            }
        });
    }

    pub async fn fetch_tool_blob(&self, blob_ref: &str) -> Result<String, EngineError> {
        let valid = blob_ref.split_once('/').is_some_and(|(chat, part)| {
            !chat.is_empty()
                && chat.len() <= 128
                && chat
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && !part.is_empty()
                && part.len() <= 200
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:#~-".contains(&b))
        });
        if !valid {
            return Err(EngineError::Other(format!("bad blob ref: {blob_ref}")));
        }
        let Some(edge) = self.inner.config.edge.clone() else {
            return Err(EngineError::Other("offline: no edge configured".into()));
        };
        let bearer = edge.bearer().await?;
        let (chat, part) = blob_ref.split_once('/').expect("validated above");
        let url = format!(
            "{}/blob/{}/{}",
            edge.url.trim_end_matches('/'),
            chat,
            encode_part_segment(part)
        );
        let res = self
            .inner
            .http
            .get(&url)
            .bearer_auth(&bearer)
            .send()
            .await
            .map_err(|e| {
                EngineError::Other(format!("sidecar fetch failed: {}", describe_http_error(e)))
            })?;
        if !res.status().is_success() {
            return Err(EngineError::Other(format!(
                "sidecar fetch: HTTP {}",
                res.status().as_u16()
            )));
        }
        res.text().await.map_err(|e| {
            EngineError::Other(format!(
                "sidecar body read failed: {}",
                describe_http_error(e)
            ))
        })
    }

    pub(crate) fn is_host(&self, chat_id: &str) -> bool {
        if self.workspace().is_some_and(|ws| ws.chat_deleted(chat_id)) {
            return false;
        }
        if self.is_read_only(chat_id) {
            return false;
        }
        if let Some(ws) = self.workspace() {
            if let Ok(Some(chat)) = ws.chat(chat_id) {
                return chat.device_id == self.inner.config.device_id;
            }
            if let Some(org_sync) = self.org_sync()
                && let Some(share) = org_sync.share_for(chat_id)
            {
                return share.host_device_id == self.inner.config.device_id;
            }
            return ws.is_host(chat_id);
        }
        if let Some(org_sync) = self.org_sync()
            && let Some(share) = org_sync.share_for(chat_id)
        {
            return share.host_device_id == self.inner.config.device_id;
        }
        true
    }

    pub(crate) fn default_harness(&self) -> HarnessId {
        self.inner.config.default_harness
    }

    pub(crate) fn harness_for(&self, chat_id: &str) -> HarnessId {
        self.workspace()
            .and_then(|ws| ws.chat_config(chat_id))
            .map(|config| config.harness)
            .unwrap_or(self.inner.config.default_harness)
    }

    pub(crate) fn harness_for_request(
        &self,
        chat_id: &str,
        request: &cielon_proto::RunRequest,
    ) -> HarnessId {
        request.harness.unwrap_or_else(|| self.harness_for(chat_id))
    }

    pub async fn drain_commands(&self, handle: &Arc<ChatDocHandle>) {
        self.drain_command_kind(handle, false).await;
    }

    async fn drain_command_kind(&self, handle: &Arc<ChatDocHandle>, controls_only: bool) {
        let _dispatch = if controls_only {
            None
        } else {
            match self.dispatch_guard() {
                Some(guard) => Some(guard),
                None => return,
            }
        };
        let Some(sessions) = self.sessions() else {
            return;
        };
        if !self.is_host(&handle.chat_id) {
            return;
        }
        let mut prompt_guard = if controls_only {
            None
        } else {
            handle.command_drain_lock.try_lock().ok()
        };
        let mut skipped: HashSet<String> = HashSet::new();
        loop {
            let commands = match handle.doc.read_commands() {
                Ok(commands) => commands,
                Err(err) => {
                    tracing::warn!(chat = %handle.chat_id, error = %err, "command read failed");
                    return;
                }
            };
            let still_pending = |id: &str| {
                handle.doc.read_commands().is_ok_and(|now| {
                    now.iter()
                        .any(|c| c.id == id && c.status == SessionCommandStatus::Pending)
                })
            };
            for c in &commands {
                if c.status != SessionCommandStatus::Pending || skipped.contains(&c.id) {
                    continue;
                }
                let outcome = match self.inner.store.processed_outcome(&c.id) {
                    Ok(Some(outcome)) => outcome,
                    Ok(None) => continue,
                    Err(err) => {
                        tracing::error!(
                            chat = %handle.chat_id,
                            command = %c.id,
                            error = %err,
                            "processed-ledger read failed; halting drain"
                        );
                        return;
                    }
                };
                if !lock(&self.inner.executing).contains(&c.id) && still_pending(&c.id) {
                    match outcome
                        .and_then(|(s, r)| parse_command_status(&s).map(|status| (status, r)))
                    {
                        Some((status, resolution)) => {
                            tracing::info!(
                                chat = %handle.chat_id,
                                command = %c.id,
                                ?status,
                                "reconciling already-processed command outcome into CRDT"
                            );
                            self.resolve_command(handle, &c.id, status, resolution.as_deref());
                        }
                        None => {
                            tracing::warn!(chat = %handle.chat_id, command = %c.id,
                                "command consumed but never resolved (crash mid-execute?); rejecting");
                            self.resolve_command(
                                handle,
                                &c.id,
                                SessionCommandStatus::Rejected,
                                Some("interrupted before completion — retry to send again"),
                            );
                        }
                    }
                    skipped.insert(c.id.clone());
                }
            }
            let is_processed = |id: &str| match self.inner.store.is_processed(id) {
                Ok(processed) => processed,
                Err(err) => {
                    tracing::error!(
                        chat = %handle.chat_id,
                        command = %id,
                        error = %err,
                        "processed-ledger read failed; failing closed"
                    );
                    true
                }
            };
            let Some(entry) = commands
                .iter()
                .find(|c| {
                    c.status == SessionCommandStatus::Pending
                        && !skipped.contains(&c.id)
                        && !is_processed(&c.id)
                        && (prompt_guard.is_some()
                            || !matches!(
                                c.payload,
                                SessionCommandPayload::Run { .. }
                                    | SessionCommandPayload::Steer { .. }
                            ))
                })
                .cloned()
            else {
                if prompt_guard.is_none() && !controls_only {
                    prompt_guard = Some(handle.command_drain_lock.lock().await);
                    continue;
                }
                return;
            };
            let disposition = {
                let messages = handle.doc.read_entries_shared().unwrap_or_default();
                let (current_turn_id, turn_is_past) =
                    interrupt_turn_context(&entry, &commands, &messages);
                evaluate_command(
                    &entry,
                    &EvaluationContext {
                        is_processed: &is_processed,
                        now_ms: now_ms(),
                        entries: &commands,
                        current_turn_id,
                        turn_is_past: &turn_is_past,
                    },
                )
            };
            if matches!(disposition, CommandDisposition::Execute) {
                let missing = self.missing_attachments(&entry);
                if !missing.is_empty() {
                    self.fetch_from_store(&handle.chat_id, &missing);
                    if now_ms().saturating_sub(entry.issued_at) < ATTACHMENT_WAIT_MAX_MS
                        || self.bytes_on_their_way(&missing)
                    {
                        tracing::info!(chat = %handle.chat_id, command = %entry.id,
                            missing = missing.len(), "command deferred: attachment bytes in transit");
                        self.arm_attachment_wait(handle);
                        return;
                    }
                    let Some(_executing) =
                        ExecutingGuard::acquire(&self.inner.executing, entry.id.clone())
                    else {
                        skipped.insert(entry.id.clone());
                        continue;
                    };
                    match self.inner.store.mark_processed(&entry.id) {
                        Ok(true) => {}
                        Ok(false) => {
                            skipped.insert(entry.id.clone());
                            continue;
                        }
                        Err(err) => {
                            tracing::error!(chat = %handle.chat_id, error = %err,
                                "processed-ledger write failed; halting drain");
                            return;
                        }
                    }
                    tracing::warn!(chat = %handle.chat_id, command = %entry.id,
                        "command rejected: attachments never arrived");
                    self.forget_store_looks(&missing);
                    self.resolve_command(
                        handle,
                        &entry.id,
                        SessionCommandStatus::Rejected,
                        Some("attachments never arrived"),
                    );
                    continue;
                }
            }
            let Some(_executing) =
                ExecutingGuard::acquire(&self.inner.executing, entry.id.clone())
            else {
                skipped.insert(entry.id.clone());
                continue;
            };
            match self.inner.store.mark_processed(&entry.id) {
                Ok(true) => {}
                Ok(false) => {
                    skipped.insert(entry.id.clone());
                    continue;
                }
                Err(err) => {
                    tracing::error!(chat = %handle.chat_id, error = %err, "processed-ledger write failed; halting drain");
                    return;
                }
            }
            match disposition {
                CommandDisposition::Skip => {
                    skipped.insert(entry.id.clone());
                }
                CommandDisposition::Expired => {
                    self.resolve_command(handle, &entry.id, SessionCommandStatus::Expired, None);
                }
                CommandDisposition::Superseded => {
                    self.resolve_command(handle, &entry.id, SessionCommandStatus::Superseded, None);
                }
                CommandDisposition::Execute => {
                    if matches!(
                        entry.payload,
                        SessionCommandPayload::Run { .. } | SessionCommandPayload::Steer { .. }
                    ) {
                        crate::wake_trace::mark_command(entry.issued_at);
                        tracing::debug!(target: "first_word", chat = %handle.chat_id, "drain picked the run");
                        self.await_earlier_controls(handle, &entry.id).await;
                    }
                    let (status, resolution) = match self.execute(&sessions, handle, &entry).await {
                        Ok(outcome) => outcome,
                        Err(err) => (SessionCommandStatus::Rejected, Some(err.to_string())),
                    };
                    self.resolve_command(handle, &entry.id, status, resolution.as_deref());
                }
            }
        }
    }

    fn missing_attachments(&self, entry: &SessionCommandEntry) -> Vec<String> {
        let refs: Vec<String> = match &entry.payload {
            SessionCommandPayload::Run { request, .. } => request
                .attachments
                .iter()
                .filter(|p| crate::uploads::is_pending_ref(p))
                .cloned()
                .collect(),
            SessionCommandPayload::Steer { prompt, .. }
            | SessionCommandPayload::PostMessage { text: prompt, .. } => {
                crate::uploads::pending_refs_in(prompt)
            }
            _ => Vec::new(),
        };
        if refs.is_empty() {
            return refs;
        }
        let Some(uploads) = self.inner.uploads.get() else {
            return Vec::new();
        };
        refs.into_iter()
            .filter(|r| uploads.resolve_pending(r).is_none())
            .collect()
    }

    fn arm_attachment_wait(&self, handle: &Arc<ChatDocHandle>) {
        let chat = handle.chat_id.clone();
        if !lock(&self.inner.drain_waiting).insert(chat.clone()) {
            return;
        }
        let weak = Arc::downgrade(handle);
        let host = self.clone();
        self.spawn_worker(async move {
            loop {
                tokio::time::sleep(ATTACHMENT_WAIT_RECHECK).await;
                let Some(handle) = weak.upgrade() else { break };
                if !host.awaiting_attachments(&handle) {
                    break;
                }
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
                let Some(handle) = weak.upgrade() else { break };
                if !host.awaiting_attachments(&handle) {
                    break;
                }
            }
            lock(&host.inner.drain_waiting).remove(&chat);
        });
    }

    fn awaiting_attachments(&self, handle: &Arc<ChatDocHandle>) -> bool {
        let commands = handle.doc.read_commands().unwrap_or_default();
        let command_waiting = commands.iter().any(|c| {
            c.status == SessionCommandStatus::Pending
                && !self.inner.store.is_processed(&c.id).unwrap_or(false)
                && !self.missing_attachments(c).is_empty()
        });
        command_waiting
            || handle
                .doc
                .read_queue()
                .ok()
                .and_then(|q| q.into_iter().next())
                .is_some_and(|head| !self.missing_row_attachments(&head).is_empty())
    }

    fn resolve_request_attachments(&self, request: &mut cielon_proto::RunRequest) {
        self.resolve_attachment_refs(&mut request.prompt, &mut request.attachments);
    }

    fn resolve_attachment_refs(&self, prompt: &mut String, attachments: &mut [String]) {
        let Some(uploads) = self.inner.uploads.get() else {
            return;
        };
        for path in attachments.iter_mut() {
            if let Some(abs) = uploads.localize(path) {
                *prompt = crate::uploads::rewrite_pending_ref(prompt, path, &abs);
                *path = abs;
            }
        }
        for path in crate::uploads::attachment_lines_in(&prompt.clone()) {
            if let Some(abs) = uploads.localize(&path) {
                *prompt = crate::uploads::rewrite_pending_ref(prompt, &path, &abs);
            }
        }
    }

    fn missing_row_attachments(&self, item: &QueuedMessage) -> Vec<String> {
        let Some(uploads) = self.inner.uploads.get() else {
            return Vec::new();
        };
        let mut refs: Vec<String> = item
            .attachments
            .iter()
            .filter(|p| crate::uploads::is_pending_ref(p))
            .cloned()
            .collect();
        for r in crate::uploads::pending_refs_in(&item.text) {
            if !refs.contains(&r) {
                refs.push(r);
            }
        }
        refs.into_iter()
            .filter(|r| uploads.resolve_pending(r).is_none())
            .collect()
    }

    fn resolve_prompt_attachments(&self, prompt: &str) -> String {
        let Some(uploads) = self.inner.uploads.get() else {
            return prompt.to_string();
        };
        let mut out = prompt.to_string();
        let mut refs = crate::uploads::pending_refs_in(prompt);
        for path in crate::uploads::attachment_lines_in(prompt) {
            if !refs.contains(&path) {
                refs.push(path);
            }
        }
        for r in refs {
            if let Some(abs) = uploads.localize(&r) {
                out = crate::uploads::rewrite_pending_ref(&out, &r, &abs);
            }
        }
        out
    }

    fn resolve_command(
        &self,
        handle: &ChatDocHandle,
        command_id: &str,
        status: SessionCommandStatus,
        resolution: Option<&str>,
    ) {
        if let Err(err) = self.inner.store.record_processed_outcome(
            command_id,
            command_status_str(status),
            resolution,
        ) {
            tracing::warn!(
                chat = %handle.chat_id,
                command = %command_id,
                error = %err,
                "processed-outcome write failed"
            );
        }
        if command_id.starts_with("peer-") {
            let deferred = status == SessionCommandStatus::Applied
                && handle.doc.read_queue().is_ok_and(|rows| rows.iter().any(|row| {
                    handle.doc.queued_meta(&row.id).and_then(|(_, cid)| cid).as_deref() == Some(command_id)
                }));
            if !deferred {
                let _ = std::fs::remove_file(self.peer_grant_path(&handle.chat_id, command_id));
            }
        }
        if let Err(err) = handle
            .doc
            .set_command_status(command_id, status, resolution)
        {
            tracing::warn!(
                chat = %handle.chat_id,
                command = %command_id,
                error = %err,
                "command outcome write failed"
            );
        }
    }

    fn record_relayed_outcome(
        &self,
        handle: &ChatDocHandle,
        command_id: &str,
        status: SessionCommandStatus,
        resolution: Option<&str>,
    ) {
        if let Err(err) = self.inner.store.record_processed_outcome(
            command_id,
            command_status_str(status),
            resolution,
        ) {
            tracing::warn!(
                chat = %handle.chat_id,
                command = %command_id,
                error = %err,
                "relayed processed-outcome write failed"
            );
        }
        let _ = handle
            .doc
            .set_command_status(command_id, status, resolution);
    }

    fn cancelled_by_stop(
        &self,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
    ) -> Option<String> {
        let message_id = match &entry.payload {
            SessionCommandPayload::Run { message_id, .. } => message_id.clone(),
            SessionCommandPayload::Steer { message_id, .. } => {
                message_id.clone().unwrap_or_else(|| entry.id.clone())
            }
            _ => return None,
        };
        let stop = lock(&handle.stopped_by).clone()?;
        let commands = handle.doc.read_commands().ok()?;
        let at = commands.iter().position(|c| c.id == entry.id)?;
        let stop_at = commands.iter().position(|c| c.id == stop)?;
        (at < stop_at).then_some(message_id)
    }

    fn is_shared_multi_participant(
        handle: &ChatDocHandle,
        share: Option<&cielon_proto::ShareSummary>,
        author_user_id: Option<&str>,
    ) -> bool {
        let Some(share) = share else {
            return false;
        };
        if !share.members.is_empty()
            || author_user_id.is_some_and(|uid| uid != share.owner_user_id)
        {
            return true;
        }
        handle.doc.read_entries_shared().is_ok_and(|entries| {
            let mut uids: HashSet<&str> = entries
                .iter()
                .filter_map(|e| e.author_user_id.as_deref())
                .collect();
            if let Some(u) = author_user_id {
                uids.insert(u);
            }
            uids.len() > 1
        })
    }

    fn format_speaker_prompt(
        prompt: &str,
        speaker: Option<&str>,
        include_speaker: bool,
    ) -> String {
        let Some(name) = speaker.map(str::trim).filter(|n| !n.is_empty()) else {
            return prompt.to_string();
        };
        if !include_speaker
            || prompt.trim().is_empty()
            || prompt.trim_start().starts_with('/')
            || cielon_proto::invocation::leading_command(prompt).is_some()
        {
            return prompt.to_string();
        }
        format!("[From {name}]: {prompt}")
    }

    fn collect_pending_human_context(handle: &ChatDocHandle) -> Option<String> {
        let entries = handle.doc.read_entries_shared().ok()?;
        let mut lines: Vec<String> = entries
            .iter()
            .rev()
            .take_while(|e| e.role == MessageRole::User && e.human_only)
            .filter_map(|e| {
                let body = e
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        MessagePart::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let trimmed = body.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let speaker = e
                    .author_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(e.author_user_id.as_deref())
                    .unwrap_or("Teammate");
                Some(format!("{speaker}: {trimmed}"))
            })
            .collect();
        if lines.is_empty() {
            return None;
        }
        lines.reverse();
        Some(format!(
            "[Team discussion since your last reply — for context only]\n{}\n[End of team discussion]",
            lines.join("\n")
        ))
    }

    fn prepend_human_context(prompt: &str, human_ctx: Option<&str>) -> String {
        let Some(ctx) = human_ctx else {
            return prompt.to_string();
        };
        if prompt.trim_start().starts_with('/') {
            return prompt.to_string();
        }
        format!("{ctx}\n\n{prompt}")
    }

    async fn lookup_verified_command_author(
        &self,
        handle: &ChatDocHandle,
        chat_id: &str,
        command_id: &str,
    ) -> Option<cielon_proto::CommandAuthor> {
        if let Some(author) = handle.cached_command_author(command_id) {
            return Some(author);
        }
        if let Some(author) = lock(&handle.chat2)
            .as_ref()
            .and_then(|c| c.command_author(command_id))
        {
            handle.record_command_author(author.clone());
            return Some(author);
        }
        let org = self.org_sync()?;
        if !org.has_edge() {
            return None;
        }
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            }
            match org.fetch_command_author(chat_id, command_id).await {
                Ok(Some(author)) => {
                    handle.record_command_author(author.clone());
                    return Some(author);
                }
                Ok(None) => {
                    if let Some(author) = handle.cached_command_author(command_id).or_else(|| {
                        lock(&handle.chat2)
                            .as_ref()
                            .and_then(|c| c.command_author(command_id))
                    }) {
                        handle.record_command_author(author.clone());
                        return Some(author);
                    }
                }
                Err(err) => {
                    tracing::debug!(
                        chat = %chat_id,
                        command = %command_id,
                        error = %err,
                        "fetch_command_author failed"
                    );
                }
            }
        }
        None
    }

    fn command_author_kind(payload: &SessionCommandPayload) -> cielon_proto::CommandAuthorKind {
        match payload {
            SessionCommandPayload::Run { .. } => cielon_proto::CommandAuthorKind::Run,
            SessionCommandPayload::Steer { .. } => cielon_proto::CommandAuthorKind::Steer,
            SessionCommandPayload::PostMessage { .. } => cielon_proto::CommandAuthorKind::HumanOnly,
            SessionCommandPayload::Interrupt {} | SessionCommandPayload::RespondInput { .. } => {
                cielon_proto::CommandAuthorKind::Other
            }
        }
    }

    async fn verify_shared_command_identity(
        &self,
        handle: &ChatDocHandle,
        chat_id: &str,
        entry: &SessionCommandEntry,
        share: &cielon_proto::ShareSummary,
    ) -> Result<
        (Option<String>, Option<String>, bool, bool),
        (SessionCommandStatus, Option<String>),
    > {
        let _ = handle.doc.mark_was_shared();
        if share.frozen {
            return Err((
                SessionCommandStatus::Rejected,
                Some("shared session is frozen".into()),
            ));
        }
        let rpc_grant = cielon_rpc::caller().peer_grant().cloned();
        let payload_kind = Self::command_author_kind(&entry.payload);
        let verified_uid = if entry.id.starts_with("peer-") {
            let Some((grant, kind)) = self.verified_peer_grant(
                chat_id,
                &entry.id,
                entry.author_user_id.as_deref(),
                share,
            ) else {
                return Err((
                    SessionCommandStatus::Rejected,
                    Some("unverified command author".into()),
                ));
            };
            if kind != entry.kind()
                || rpc_grant
                    .as_ref()
                    .is_some_and(|g| g.user_id != grant.user_id)
                || (grant.owner_only_approvals
                    && grant.user_id != share.owner_user_id
                    && matches!(entry.payload, SessionCommandPayload::RespondInput { .. }))
            {
                return Err((
                    SessionCommandStatus::Rejected,
                    Some("shared command grant mismatch".into()),
                ));
            }
            Some(grant.user_id)
        } else if entry.issued_by == self.inner.config.device_id
            && rpc_grant.is_none()
            && entry.author_user_id.is_none()
            && self
                .inner
                .store
                .is_local_owner_command(&entry.id)
                .unwrap_or(false)
        {
            self.org_sync()
                .and_then(|o| o.current_user_id())
                .or_else(|| Some(share.owner_user_id.clone()))
        } else {
            let author = self
                .lookup_verified_command_author(handle, chat_id, &entry.id)
                .await;
            let Some(author) = author else {
                return Err((
                    SessionCommandStatus::Rejected,
                    Some("unverified command author".into()),
                ));
            };
            if !author.role.can_drive() {
                return Err((
                    SessionCommandStatus::Rejected,
                    Some("viewer cannot issue commands on shared session".into()),
                ));
            }
            if let Some(grant) = rpc_grant
                && author.author_user_id != grant.user_id
            {
                return Err((
                    SessionCommandStatus::Rejected,
                    Some("command author does not match caller grant".into()),
                ));
            }
            if matches!(
                payload_kind,
                cielon_proto::CommandAuthorKind::Run | cielon_proto::CommandAuthorKind::Steer
            ) && matches!(
                author.command_kind,
                Some(
                    cielon_proto::CommandAuthorKind::HumanOnly
                        | cielon_proto::CommandAuthorKind::Other
                )
            ) {
                return Err((
                    SessionCommandStatus::Rejected,
                    Some(
                        "command_kind_mismatch: command was not reserved for running or steering a turn"
                            .into(),
                    ),
                ));
            }
            Some(author.author_user_id)
        };
        let is_owner = verified_uid.as_deref() == Some(share.owner_user_id.as_str());
        let is_permanent_driver = is_owner
            || verified_uid.as_deref().is_some_and(|uid| {
                share.members.iter().find(|m| m.user_id == uid).map_or(
                    share.org_role == cielon_proto::OrgShareRole::Driver,
                    |member| member.role == cielon_proto::ShareRole::Driver,
                )
            });
        let verified_name = match (&verified_uid, self.org_sync()) {
            (Some(uid), Some(org)) => org.resolve_member_name(uid).await,
            _ => None,
        };
        Ok((verified_uid, verified_name, is_owner, is_permanent_driver))
    }

    async fn authorize_shared_command_grant(
        &self,
        chat_id: &str,
        share: &cielon_proto::ShareSummary,
        verified_uid: Option<&str>,
        is_owner: bool,
        is_permanent_driver: bool,
        command_id: &str,
        phase: &str,
        command_kind: cielon_proto::CommandAuthorKind,
    ) -> Result<(), (SessionCommandStatus, Option<String>)> {
        if is_owner || is_permanent_driver {
            return Ok(());
        }
        let Some(uid) = verified_uid else {
            return Err((
                SessionCommandStatus::Rejected,
                Some("unverified command author".into()),
            ));
        };
        if !share.supports_control_grants {
            return Err((
                SessionCommandStatus::Rejected,
                Some("incompatible_host: host does not support temporary control grants".into()),
            ));
        }
        let Some(org) = self.org_sync().filter(|o| o.has_edge()) else {
            return Err((
                SessionCommandStatus::Rejected,
                Some("Driver access is no longer active".into()),
            ));
        };
        match org
            .authorize_command_dispatch(chat_id, uid, command_id, phase, Some(command_kind))
            .await
        {
            Ok(auth) if auth.allowed => {
                if command_kind == cielon_proto::CommandAuthorKind::Other
                    && auth.grant_scope == Some(cielon_proto::ControlGrantScope::OneTurn)
                {
                    return Err((
                        SessionCommandStatus::Rejected,
                        Some("Single-turn control grant only permits running or steering a turn".into()),
                    ));
                }
                Ok(())
            }
            Ok(auth) => Err((
                SessionCommandStatus::Rejected,
                Some(
                    auth.reason
                        .or(auth.message)
                        .unwrap_or_else(|| "Driver access is no longer active".into()),
                ),
            )),
            Err(err) => Err((
                SessionCommandStatus::Rejected,
                Some(format!("control grant authorization failed: {err}")),
            )),
        }
    }

    async fn execute(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
    ) -> Result<(SessionCommandStatus, Option<String>), EngineError> {
        let chat_id = &handle.chat_id;
        if self.workspace().is_some_and(|ws| ws.chat_deleted(chat_id)) {
            return Ok((
                SessionCommandStatus::Rejected,
                Some("chat was deleted".into()),
            ));
        }
        let share = self.org_sync().and_then(|o| o.share_for(chat_id));
        let delegated_origin = lock(&self.inner.delegated_command_origins).remove(&entry.id);
        if entry.id.starts_with("delegated-") && delegated_origin.is_none() {
            return Ok((
                SessionCommandStatus::Rejected,
                Some("Unverified delegated command origin".into()),
            ));
        }
        let (verified_uid, verified_name, is_owner, is_permanent_driver) =
            if let Some(share_ref) = share.as_ref() {
                match self
                    .verify_shared_command_identity(handle, chat_id, entry, share_ref)
                    .await
                {
                    Ok(v) => v,
                    Err(rejected) => return Ok(rejected),
                }
            } else {
                // Guard against pending remote participant work falling into the private
                // owner path after unshare, cleared ACL, or org switch. Preserve genuine
                // private owner and same-owner multi-device commands.
                let rpc_grant = cielon_rpc::caller().peer_grant().cloned();
                if entry.id.starts_with("peer-") {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("Shared access has ended".into()),
                    ));
                }
                let is_local_owner = entry.issued_by == self.inner.config.device_id
                    && rpc_grant.is_none()
                    && entry.author_user_id.is_none()
                    && self
                        .inner
                        .store
                        .is_local_owner_command(&entry.id)
                        .unwrap_or(false);
                if !is_local_owner {
                    let current_uid = self.org_sync().and_then(|o| o.current_user_id());
                    let has_foreign_author = entry
                        .author_user_id
                        .as_deref()
                        .is_some_and(|u| current_uid.as_deref() != Some(u))
                        || rpc_grant
                            .as_ref()
                            .is_some_and(|g| current_uid.as_deref() != Some(g.user_id.as_str()));
                    let known_shared = handle.doc.was_shared()
                        || self
                            .org_sync()
                            .is_some_and(|o| o.was_share_removed_or_known(chat_id));
                    if known_shared || has_foreign_author {
                        let verified_owner_multi_device = if !has_foreign_author {
                            self.lookup_verified_command_author(handle, chat_id, &entry.id)
                                .await
                                .is_some_and(|author| {
                                    current_uid.as_deref() == Some(author.author_user_id.as_str())
                                        && author.role == cielon_proto::ShareRole::Owner
                                })
                        } else {
                            false
                        };
                        if !verified_owner_multi_device {
                            return Ok((
                                SessionCommandStatus::Rejected,
                                Some("Shared access has ended".into()),
                            ));
                        }
                    }
                }
                (None, None, true, true)
            };
        let chat_archived = self
            .workspace()
            .and_then(|ws| ws.chat(chat_id).ok().flatten())
            .is_some_and(|c| c.archived)
            || share.as_ref().is_some_and(|s| s.archived);
        if chat_archived && !is_owner {
            return Ok((
                SessionCommandStatus::Rejected,
                Some("shared chat is archived".into()),
            ));
        }
        let local_driver = share.as_ref().is_some_and(|s| {
            verified_uid.as_deref() != Some(s.owner_user_id.as_str())
                && (s.host_kind == cielon_proto::SessionHostKind::Local
                    || !cielon_proto::is_cloud_device(&self.inner.config.device_id, ""))
        });
        let is_shared_multi =
            Self::is_shared_multi_participant(handle, share.as_ref(), verified_uid.as_deref());
        let speaker = verified_name.clone().or_else(|| verified_uid.clone());
        let driver = !is_owner || delegated_origin.is_some();
        let is_local_owner_entry = is_owner
            && delegated_origin.is_none()
            && entry.issued_by == self.inner.config.device_id
            && entry.author_user_id.is_none()
            && !entry.id.starts_with("peer-")
            && !entry.id.starts_with("delegated-")
            && self
                .inner
                .store
                .is_local_owner_command(&entry.id)
                .unwrap_or(false);
        let (provider_share, provider_uid) = if let Some(origin) = delegated_origin.as_ref() {
            let Some(source) = self
                .org_sync()
                .and_then(|o| o.share_for(&origin.share_chat_id))
            else {
                return Ok((
                    SessionCommandStatus::Rejected,
                    Some("Shared access has ended".into()),
                ));
            };
            (Some(source), Some(origin.user_id.clone()))
        } else {
            (share.clone(), verified_uid.clone())
        };

        if !matches!(entry.payload, SessionCommandPayload::PostMessage { .. })
            && let Some(message_id) = self.cancelled_by_stop(handle, entry)
        {
            let stopped_harness = match &entry.payload {
                SessionCommandPayload::Run { request, .. } => Some(if driver {
                    self.harness_for(chat_id)
                } else {
                    self.harness_for_request(chat_id, request)
                }),
                SessionCommandPayload::Steer { .. } => Some(
                    sessions
                        .live_harness(chat_id)
                        .or_else(|| {
                            sessions
                                .last_request(chat_id)
                                .map(|req| self.harness_for_request(chat_id, &req))
                        })
                        .unwrap_or_else(|| self.harness_for(chat_id)),
                ),
                _ => None,
            };
            if let Some(harness) = stopped_harness
                && let Some(rejected) = self
                    .provider_shared_driver_rejection(
                        chat_id,
                        provider_share.as_ref(),
                        provider_uid.as_deref(),
                        harness,
                        None,
                    )
                    .await
            {
                self.release_viewer_reservation_on_rejection(
                    chat_id,
                    verified_uid.as_deref(),
                    is_owner,
                    is_permanent_driver,
                    &entry.id,
                )
                .await;
                return Ok(rejected);
            }
            if let Some(share_ref) = share.as_ref()
                && let Err(rejected) = self
                    .authorize_shared_command_grant(
                        chat_id,
                        share_ref,
                        verified_uid.as_deref(),
                        is_owner,
                        is_permanent_driver,
                        &entry.id,
                        "check",
                        Self::command_author_kind(&entry.payload),
                    )
                    .await
            {
                return Ok(rejected);
            }
            let (prompt, attachments) = match &entry.payload {
                SessionCommandPayload::Run { request, .. } => {
                    (request.prompt.clone(), request.attachments.clone())
                }
                SessionCommandPayload::Steer { prompt, .. } => (prompt.clone(), Vec::new()),
                _ => (String::new(), Vec::new()),
            };
            let row = QueuedMessage {
                id: message_id.clone(),
                text: prompt,
                attachments,
                hold_for_turn_end: false,
                issued_by: entry.issued_by.clone(),
                issued_at: entry.issued_at.min(now_ms()),
                edited_at: None,
                delivery_gate: None,
                config: None,
                proposal_apply: None,
            };
            handle.record_queued_author_with_command(
                &message_id,
                verified_uid.clone(),
                verified_name.clone(),
                Some(entry.id.clone()),
            );
            if let Some(origin) = delegated_origin {
                self.record_delegated_message_origin(chat_id, &message_id, origin);
            }
            let queued = handle.doc.read_queue().is_ok_and(|q| q.iter().any(|r| r.id == row.id));
            if !queued {
                if is_local_owner_entry {
                    self.inner
                        .store
                        .record_local_owner_command(&row.id, now_ms())?;
                }
                if let Err(err) = handle.doc.insert_queued(0, &row) {
                    tracing::warn!(chat = %chat_id, error = %err, "message cancelled by a Stop not kept in the queue");
                }
            }
            handle.queue_paused.store(true, Ordering::Release);
            handle.publish_queue();
            tracing::info!(chat = %chat_id, "prompt sent before a Stop that has acted: held in the queue");
            return Ok((
                SessionCommandStatus::Applied,
                Some("cancelled by the Stop sent after it".into()),
            ));
        }
        match &entry.payload {
            SessionCommandPayload::Run {
                request,
                message_id,
            } => {
                if chat_archived && is_owner {
                    self.unarchive_on_send(chat_id);
                }
                // A Driver supplies the message, never the working directory,
                // worktree, harness, permission mode or auto-approval settings.
                let mut request = if driver {
                    let Some(mut local) = self.request_from_chat_row(chat_id, &request.prompt) else {
                        return Ok((SessionCommandStatus::Rejected, Some("Host chat unavailable".into())));
                    };
                    local.attachments = request
                        .attachments
                        .iter()
                        .filter(|path| crate::uploads::is_pending_ref(path))
                        .cloned()
                        .collect();
                    local
                } else {
                    request.clone()
                };
                request.mcp = None;
                request.extra_mcp.clear();
                request.env.clear();
                request.system_instructions = None;
                request.disable_native_subagents = false;
                request.code_mode = false;
                request.zeron_mcp_only = false;
                let harness = self.harness_for_request(chat_id, &request);
                if let Some(rejected) = self
                    .provider_shared_driver_rejection(
                        chat_id,
                        provider_share.as_ref(),
                        provider_uid.as_deref(),
                        harness,
                        Some(&request),
                    )
                    .await
                {
                    self.release_viewer_reservation_on_rejection(
                        chat_id,
                        verified_uid.as_deref(),
                        is_owner,
                        is_permanent_driver,
                        &entry.id,
                    )
                    .await;
                    return Ok(rejected);
                }
                self.resolve_request_attachments(&mut request);
                let worktree_spec = request.worktree.take();
                let fresh_worktree = match &worktree_spec {
                    Some(spec) => {
                        let (cwd, fresh) = self.materialize_worktree(chat_id, &spec).await?;
                        request.cwd = cwd;
                        fresh
                    }
                    None => None,
                };
                if let Some(ws) = self.workspace() {
                    ws.claim_chat(chat_id, Some(&request.cwd))?;
                    if cielon_proto::projectless::is_home_cwd(&request.cwd)
                        && let Ok(Some(chat)) = ws.chat(chat_id)
                        && let Some(cwd) = chat.cwd.filter(|cwd| {
                            chat.space_id.is_none() && cielon_proto::projectless::is_scratch_cwd(cwd)
                        })
                    {
                        request.cwd = cwd;
                    }
                    if let Some(wt) = &fresh_worktree {
                        if let Err(err) = ws.set_chat_cwd(chat_id, &wt.path) {
                            tracing::warn!(chat = %chat_id, error = %err, "worktree cwd stamp failed");
                        }
                        if let Err(err) = ws.set_chat_branch(chat_id, &wt.branch) {
                            tracing::warn!(chat = %chat_id, error = %err, "worktree branch stamp failed");
                        }
                    }
                }
                if let Some(spec) = worktree_spec.as_ref()
                    && spec.space_id.is_some()
                {
                    self.complete_worktree_setup_handoff(
                        &entry.id,
                        chat_id,
                        spec,
                        fresh_worktree.as_ref(),
                    );
                }
                let chat_config = self.workspace().and_then(|ws| ws.chat_config(chat_id));
                if let Some(config) = &chat_config {
                    request.inherit_chat_config(harness, config);
                }
                if let Some(ws) = self.workspace()
                    && chat_config.is_none()
                {
                    let config = cielon_proto::ChatConfig {
                        harness,
                        model: request.model.clone(),
                        reasoning: request.reasoning,
                        unrecognized_reasoning: None,
                        unrecognized_sandbox: None,
                        model_options: request.model_options.clone(),
                        sandbox: request.sandbox,
                        access: request.access,
                        plan: request.plan,
                    };
                    if let Err(err) = ws.set_chat_config(chat_id, &config) {
                        tracing::warn!(chat = %chat_id, error = %err, "run-config backfill failed");
                    }
                }
                let other_provider = sessions.live_harness(chat_id).is_some_and(|live| live != harness);
                let sent_before_turn = sessions
                    .turn_started_ms(chat_id)
                    .is_some_and(|started| entry.issued_at < started)
                    && self.live_turn_sent_earlier(handle, entry, message_id);
                if other_provider
                    || sent_before_turn
                    || sessions.transport_restart_blocked_by_busy(chat_id, harness, &request)
                    || sessions.defers_to_turn_end(chat_id, Some((harness, &request)))
                {
                    if let Some(share_ref) = share.as_ref()
                        && let Err(rejected) = self
                            .authorize_shared_command_grant(
                                chat_id,
                                share_ref,
                                verified_uid.as_deref(),
                                is_owner,
                                is_permanent_driver,
                                &entry.id,
                                "reserve",
                                cielon_proto::CommandAuthorKind::Run,
                            )
                            .await
                    {
                        return Ok(rejected);
                    }
                    handle.record_queued_author_with_command(
                        message_id,
                        verified_uid.clone(),
                        verified_name.clone(),
                        Some(entry.id.clone()),
                    );
                    if let Some(origin) = delegated_origin {
                        self.record_delegated_message_origin(chat_id, &message_id, origin);
                    }
                    self.hold_until_turn_end(
                        handle,
                        message_id,
                        &request.prompt,
                        &entry.issued_by,
                        entry.issued_at,
                        false,
                        Some(&request),
                        is_local_owner_entry,
                    )?;
                    return Ok((
                        SessionCommandStatus::Applied,
                        Some("held until the turn ends".into()),
                    ));
                }
                if let Some(share_ref) = share.as_ref()
                    && let Err(rejected) = self
                        .authorize_shared_command_grant(
                            chat_id,
                            share_ref,
                            verified_uid.as_deref(),
                            is_owner,
                            is_permanent_driver,
                            &entry.id,
                            "dispatch",
                            cielon_proto::CommandAuthorKind::Run,
                        )
                        .await
                {
                    return Ok(rejected);
                }
                sessions.note_provider_switch(chat_id, harness, handle, Some(message_id));
                let human_ctx = Self::collect_pending_human_context(handle);
                if let Err(err) = handle.write_user_message_with_author(
                    message_id,
                    &request.prompt,
                    entry.issued_at.min(now_ms()),
                    verified_uid.as_deref(),
                    verified_name.as_deref(),
                ) {
                    tracing::warn!(chat = %chat_id, error = %err, "canonical user-message write failed");
                }
                request.prompt = Self::prepend_human_context(
                    &Self::format_speaker_prompt(
                        &request.prompt,
                        speaker.as_deref(),
                        is_shared_multi,
                    ),
                    human_ctx.as_deref(),
                );
                if let Some(origin) = delegated_origin.as_ref() {
                    self.record_turn_author(
                        chat_id,
                        Some(&origin.user_id),
                        Some(&origin.share_chat_id),
                    );
                } else {
                    self.record_turn_author(chat_id, verified_uid.as_deref(), None);
                }
                self.dispatch_with_source_context(
                    sessions,
                    chat_id,
                    harness,
                    request,
                    Some(message_id.clone()),
                )
                .await?;
                let was_paused = handle.queue_paused.swap(false, Ordering::AcqRel);
                if was_paused && !sessions.turn_in_flight(chat_id) {
                    let host = self.clone();
                    let handle = handle.clone();
                    self.spawn_worker(async move {
                        host.drain_queue(&handle).await;
                    });
                }
                Ok((SessionCommandStatus::Applied, None))
            }
            SessionCommandPayload::Steer { prompt, message_id } => {
                if chat_archived && is_owner {
                    self.unarchive_on_send(chat_id);
                }
                self.deliver_prompt(
                    sessions,
                    handle,
                    &entry.id,
                    &entry.issued_by,
                    prompt,
                    message_id.clone(),
                    entry.issued_at,
                    share.as_ref(),
                    verified_uid,
                    verified_name,
                    is_owner,
                    is_permanent_driver,
                    is_shared_multi,
                    delegated_origin,
                    is_local_owner_entry,
                )
                .await
            }
            SessionCommandPayload::PostMessage {
                text,
                message_id,
                mentions,
            } => {
                if let Some(share_ref) = share.as_ref()
                    && let Err(rejected) = self
                        .authorize_shared_command_grant(
                            chat_id,
                            share_ref,
                            verified_uid.as_deref(),
                            is_owner,
                            is_permanent_driver,
                            &entry.id,
                            "check",
                            cielon_proto::CommandAuthorKind::HumanOnly,
                        )
                        .await
                {
                    return Ok(rejected);
                }
                let resolved = self.resolve_prompt_attachments(text);
                handle.write_human_message_with_author(
                    message_id,
                    &resolved,
                    entry.issued_at.min(now_ms()),
                    verified_uid.as_deref(),
                    verified_name.as_deref(),
                )?;
                if let Some(ws) = self.workspace() {
                    ws.note_message(chat_id, &resolved);
                }
                if share.is_some()
                    && !mentions.is_empty()
                    && let Some(org) = self.org_sync()
                {
                    let chat_id = chat_id.clone();
                    let message_id = message_id.clone();
                    let mentions = mentions.clone();
                    let preview: String = resolved.chars().take(200).collect();
                    self.spawn_worker(async move {
                        if let Err(err) = org
                            .notify_chat_mentions(&chat_id, &message_id, &mentions, &preview)
                            .await
                        {
                            tracing::warn!(
                                chat = %chat_id,
                                error = %err,
                                "human-only mention notification failed"
                            );
                        }
                    });
                }
                Ok((SessionCommandStatus::Applied, None))
            }
            SessionCommandPayload::Interrupt {} => {
                if let Some(share_ref) = share.as_ref()
                    && let Err(rejected) = self
                        .authorize_shared_command_grant(
                            chat_id,
                            share_ref,
                            verified_uid.as_deref(),
                            is_owner,
                            is_permanent_driver,
                            &entry.id,
                            "check",
                            cielon_proto::CommandAuthorKind::Other,
                        )
                        .await
                {
                    return Ok(rejected);
                }
                self.await_earlier_prompts(sessions, handle, &entry.id)
                    .await;
                *lock(&handle.stopped_by) = Some(entry.id.clone());
                if let Ok(commands) = handle.doc.read_commands()
                    && let Some(at) = commands.iter().position(|c| c.id == entry.id)
                {
                    let earlier = commands[..at]
                        .iter()
                        .filter(|c| c.status == SessionCommandStatus::Pending)
                        .filter_map(|c| match &c.payload {
                            SessionCommandPayload::Run { message_id, .. } => {
                                Some(message_id.clone())
                            }
                            SessionCommandPayload::Steer { message_id, .. } => {
                                Some(message_id.clone().unwrap_or_else(|| c.id.clone()))
                            }
                            _ => None,
                        })
                        .collect();
                    sessions.cancel_sent_messages(&handle.chat_id, earlier);
                }
                self.interrupt_and_pause_queue(sessions, handle).await?;
                Ok((SessionCommandStatus::Applied, None))
            }
            SessionCommandPayload::RespondInput {
                request_id,
                answers,
            } => {
                if driver
                    && (local_driver
                        || provider_share.as_ref().is_some_and(|s| {
                            s.owner_only_approvals
                                || s.host_kind == cielon_proto::SessionHostKind::Local
                        }))
                {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("Only the session owner can answer approval prompts".into()),
                    ));
                }
                if let Some(share_ref) = share.as_ref()
                    && let Err(rejected) = self
                        .authorize_shared_command_grant(
                            chat_id,
                            share_ref,
                            verified_uid.as_deref(),
                            is_owner,
                            is_permanent_driver,
                            &entry.id,
                            "check",
                            cielon_proto::CommandAuthorKind::Other,
                        )
                        .await
                {
                    return Ok(rejected);
                }
                if sessions.respond_input(chat_id, request_id, answers.clone())? {
                    return Ok((SessionCommandStatus::Applied, None));
                }
                let questions = handle.doc.read_entries_shared().ok().and_then(|entries| {
                    entries
                        .iter()
                        .rev()
                        .filter(|e| e.status != Some(MessageStatus::Streaming))
                        .find_map(|e| {
                            e.parts.iter().find_map(|p| match p {
                                MessagePart::Input {
                                    request_id: rid,
                                    questions,
                                    resolved: false,
                                    ..
                                } if rid == request_id => Some(questions.clone()),
                                _ => None,
                            })
                        })
                });
                let Some(questions) = questions else {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no pending input request".into()),
                    ));
                };
                if answers.is_empty() {
                    handle.doc.resolve_input(request_id, answers)?;
                    return Ok((
                        SessionCommandStatus::Applied,
                        Some("closed unanswered".into()),
                    ));
                }
                let request = if driver {
                    self.request_from_chat_row(chat_id, "")
                } else {
                    sessions
                        .last_request(chat_id)
                        .or_else(|| self.request_from_chat_row(chat_id, ""))
                };
                let Some(mut request) = request else {
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no pending input request and no prior run config".into()),
                    ));
                };
                request.prompt = respond_input_prompt(&questions, answers);
                request.resume = None;
                request.attachments = Vec::new();
                let harness = self.harness_for_request(chat_id, &request);
                if let Some(rejected) = self
                    .provider_shared_driver_rejection(
                        chat_id,
                        provider_share.as_ref(),
                        provider_uid.as_deref(),
                        harness,
                        Some(&request),
                    )
                    .await
                {
                    self.release_viewer_reservation_on_rejection(
                        chat_id,
                        verified_uid.as_deref(),
                        is_owner,
                        is_permanent_driver,
                        &entry.id,
                    )
                    .await;
                    return Ok(rejected);
                }
                if let Err(err) = handle.doc.resolve_input(request_id, answers) {
                    tracing::warn!(chat = %chat_id, request = %request_id, error = %err,
                        "orphaned input resolve failed");
                }
                if let Some(origin) = delegated_origin.as_ref() {
                    self.record_turn_author(
                        chat_id,
                        Some(&origin.user_id),
                        Some(&origin.share_chat_id),
                    );
                } else {
                    self.record_turn_author(chat_id, verified_uid.as_deref(), None);
                }
                self.dispatch_with_source_context(sessions, chat_id, harness, request, None)
                    .await?;
                Ok((
                    SessionCommandStatus::Applied,
                    Some("answered as new turn".into()),
                ))
            }
        }
    }

    fn live_turn_sent_earlier(
        &self,
        handle: &Arc<ChatDocHandle>,
        entry: &SessionCommandEntry,
        message_id: &str,
    ) -> bool {
        let Some(live) = handle.doc.read_entries_shared().ok().and_then(|entries| {
            entries
                .iter()
                .rev()
                .find(|e| e.role == MessageRole::User && !e.human_only)
                .map(|e| e.id.clone())
        }) else {
            return false;
        };
        if live == message_id {
            return false;
        }
        handle.doc.read_commands().is_ok_and(|commands| {
            commands.iter().any(|c| {
                c.id != entry.id
                    && c.issued_at <= entry.issued_at
                    && matches!(&c.payload, SessionCommandPayload::Run { message_id, .. } if *message_id == live)
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn hold_until_turn_end(
        &self,
        handle: &Arc<ChatDocHandle>,
        message_id: &str,
        prompt: &str,
        issued_by: &str,
        issued_at: i64,
        steer: bool,
        request: Option<&cielon_proto::RunRequest>,
        is_local_owner: bool,
    ) -> Result<(), EngineError> {
        let item = QueuedMessage {
            id: message_id.to_string(),
            text: prompt.to_string(),
            attachments: request.map(|r| r.attachments.clone()).unwrap_or_default(),
            hold_for_turn_end: false,
            issued_by: if issued_by.is_empty() {
                self.inner.config.device_id.clone()
            } else {
                issued_by.to_string()
            },
            issued_at: issued_at.min(now_ms()),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        if handle.doc.read_queue()?.iter().any(|row| row.id == item.id) {
            return Ok(());
        }
        if is_local_owner {
            self.inner
                .store
                .record_local_owner_command(&item.id, now_ms())?;
        }
        if let Some(request) = request {
            lock(&handle.held_sends).insert(item.id.clone(), request.clone());
        }
        if steer {
            handle
                .doc
                .insert_queued(handle.steer_slot(&item.id)?, &item)?;
        } else {
            handle.doc.push_queued(&item)?;
        }
        handle.queue_paused.store(false, Ordering::Release);
        handle.publish_queue();
        Ok(())
    }

    /// Enforces Navigator `RetryLimit` and records a new attempt when a `Steer`
    /// command does NOT genuinely steer an active turn (i.e. it is held until turn
    /// end or falls back to starting a new turn). Returns `Ok(Some(rejected))` if
    /// the retry guardrail tripped and the turn must NOT be queued or dispatched.
    fn enforce_and_record_navigator_steer_fallback(
        &self,
        sessions: &SessionsEngine,
        chat_id: &str,
    ) -> Result<Option<(SessionCommandStatus, Option<String>)>, EngineError> {
        let Some(ws) = self.workspace() else {
            return Ok(None);
        };
        let Some(store) = sessions.navigator() else {
            return Ok(None);
        };
        let chats = ws.read_chats()?;
        let Some(chat) = chats.iter().find(|c| c.id == chat_id) else {
            return Ok(None);
        };
        let Some(parent_id) = chat.parent_chat_id.as_deref() else {
            return Ok(None);
        };
        let Some(root_nav) = crate::navigator::root_navigator_chat(&chats, parent_id) else {
            return Ok(None);
        };
        let eff = store.effective(root_nav.navigator.as_deref());
        // Acquire locks in strict `registration_lock` -> `board_lock` order (matching
        // `REGISTER_DELEGATED_TASK`) so steer fallback and concurrent worker registration
        // cannot race for the last retry slot or invert lock order.
        let reg_lock = store.registration_lock(&root_nav.id);
        let _reg_guard = reg_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let board_owner_id =
            if parent_id != root_nav.id && self.mission_board(parent_id)?.is_some() {
                parent_id.to_string()
            } else {
                root_nav.id.clone()
            };
        let lock = store.board_lock(&board_owner_id);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut board) = self.mission_board(&board_owner_id)? else {
            return Ok(None);
        };
        let open_delegation_ids: HashSet<String> = sessions
            .delegations()
            .held()
            .into_iter()
            .filter(|t| t.is_open())
            .map(|t| t.task_id)
            .collect();
        match crate::navigator::apply_steer_fallback_accounting_with_pending(
            &mut board,
            chat_id,
            eff.max_retries_per_task,
            |tid| store.pending_retry_count(&board_owner_id, tid, Some(&open_delegation_ids)),
        ) {
            Ok(false) => Ok(None),
            Ok(true) => {
                self.set_mission_board(&board_owner_id, &board)?;
                drop(_guard);
                drop(_reg_guard);
                store.notify_mission_changed(&board_owner_id);
                Ok(None)
            }
            Err(reason) => {
                self.set_mission_board(&board_owner_id, &board)?;
                drop(_guard);
                drop(_reg_guard);
                store.notify_mission_changed(&board_owner_id);
                Ok(Some((
                    SessionCommandStatus::Rejected,
                    Some(format!(
                        "Navigator paused by guardrail ({reason:?}). Ask the user to Continue or adjust guardrails before dispatching more work."
                    )),
                )))
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_provider_auth_test_override(
        &self,
        antigravity_home: Option<std::path::PathBuf>,
        user_home: Option<std::path::PathBuf>,
        env: std::collections::BTreeMap<String, String>,
    ) {
        *lock(&self.inner.provider_auth_test_override) = Some(ProviderAuthTestOverride {
            antigravity_home,
            user_home,
            env,
        });
    }

    #[cfg(test)]
    pub(crate) fn set_antigravity_auth_test_override(
        &self,
        home: Option<std::path::PathBuf>,
        env: std::collections::BTreeMap<String, String>,
    ) {
        self.set_provider_auth_test_override(home, None, env);
    }

    pub(crate) fn record_turn_author(
        &self,
        chat_id: &str,
        user_id: Option<&str>,
        origin_chat_id: Option<&str>,
    ) {
        if let Some(uid) = user_id.map(str::trim).filter(|u| !u.is_empty()) {
            lock(&self.inner.last_turn_author).insert(
                chat_id.to_owned(),
                TurnAuthorRecord {
                    user_id: uid.to_owned(),
                    origin_chat_id: origin_chat_id
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                },
            );
        } else if let Some(owner) = self
            .org_sync()
            .and_then(|o| o.current_user_id())
            .filter(|u| !u.trim().is_empty())
        {
            lock(&self.inner.last_turn_author).insert(
                chat_id.to_owned(),
                TurnAuthorRecord {
                    user_id: owner,
                    origin_chat_id: None,
                },
            );
        } else {
            lock(&self.inner.last_turn_author).remove(chat_id);
        }
    }

    fn snapshot_turn_author(&self, chat_id: &str) -> Option<TurnAuthorRecord> {
        lock(&self.inner.last_turn_author).get(chat_id).cloned()
    }

    fn restore_turn_author(&self, chat_id: &str, previous: Option<TurnAuthorRecord>) {
        let mut map = lock(&self.inner.last_turn_author);
        match previous {
            Some(record) => {
                map.insert(chat_id.to_owned(), record);
            }
            None => {
                map.remove(chat_id);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn last_turn_author(&self, chat_id: &str) -> Option<String> {
        lock(&self.inner.last_turn_author)
            .get(chat_id)
            .map(|r| r.user_id.clone())
    }

    fn record_delegated_message_origin(
        &self,
        chat_id: &str,
        message_id: &str,
        origin: DelegatedOrigin,
    ) {
        lock(&self.inner.delegated_message_origins)
            .insert((chat_id.to_owned(), message_id.to_owned()), origin);
    }

    /// Walks `chat_id` and its ancestor chain (up to `SHARED_ANCESTOR_MAX_DEPTH` hops
    /// via workspace `parent_chat_id` and any delegated `origin_chat_id`) to detect if
    /// the chat or an ancestor is shared AND the active originating turn author is a
    /// non-owner.
    pub(crate) fn shared_non_owner_origin_for_chat(
        &self,
        chat_id: &str,
    ) -> Option<(cielon_proto::ShareSummary, DelegatedOrigin)> {
        self.shared_agent_origin(chat_id).ok().flatten()
    }

    // An owner or a private chat has no delegated restriction. Missing
    // attribution on a known share is a different state and must fail closed.
    pub(crate) fn shared_agent_origin(
        &self,
        chat_id: &str,
    ) -> Result<Option<(cielon_proto::ShareSummary, DelegatedOrigin)>, &'static str> {
        let Some(org) = self.org_sync() else { return Ok(None) };
        let workspace = self.workspace();
        let mut visited: HashSet<String> = HashSet::new();
        let mut current = Some(chat_id.to_owned());
        let mut nearest_author: Option<TurnAuthorRecord> = None;
        let mut found_share: Option<cielon_proto::ShareSummary> = None;

        for _ in 0..SHARED_ANCESTOR_MAX_DEPTH {
            let Some(cid) = current.take() else {
                break;
            };
            if cid.is_empty() || !visited.insert(cid.clone()) {
                return Err("Cannot verify the originating chat");
            }
            let author_rec = lock(&self.inner.last_turn_author).get(&cid).cloned();
            if nearest_author.is_none()
                && let Some(rec) = author_rec.as_ref()
            {
                nearest_author = Some(rec.clone());
            }
            // A delegated child keeps the captured source even when its
            // parent has since begun a different turn or the child is shared.
            if let Some(origin) = author_rec
                .as_ref()
                .and_then(|a| a.origin_chat_id.as_deref())
            {
                found_share = Some(org.share_for(origin).ok_or("Shared access has ended")?);
            } else if found_share.is_none() {
                found_share = org.share_for(&cid);
                if found_share.is_none() && org.was_share_removed_or_known(&cid) {
                    return Err("Shared access verification unavailable");
                }
            }
            if nearest_author.is_some() && found_share.is_some() {
                break;
            }
            let parent_from_ws = workspace
                .as_ref()
                .and_then(|ws| ws.chat(&cid).ok().flatten())
                .and_then(|c| c.parent_chat_id);
            current = parent_from_ws.or_else(|| author_rec.and_then(|r| r.origin_chat_id));
        }

        let Some(share) = found_share else {
            return if current.is_some() {
                Err("Cannot verify the originating chat")
            } else {
                Ok(None)
            };
        };
        let author = nearest_author.ok_or("Cannot verify the shared turn author")?;
        if author.user_id == share.owner_user_id {
            return Ok(None);
        }
        let share_chat_id = share.chat_id.clone();
        Ok(Some((
            share,
            DelegatedOrigin {
                user_id: author.user_id,
                share_chat_id,
            },
        )))
    }

    pub(crate) fn set_provider_accounts(&self, accounts: crate::AgentAccounts) {
        let _ = self.inner.provider_accounts.set(accounts);
    }

    pub(crate) fn set_provider_broker(&self, broker: crate::credentials::CredentialBroker) {
        let _ = self.inner.provider_broker.set(broker);
    }

    pub(crate) async fn provider_has_non_consumer_auth(
        &self,
        chat_id: &str,
        host_kind: cielon_proto::SessionHostKind,
        harness: HarnessId,
        request: Option<&cielon_proto::RunRequest>,
    ) -> bool {
        if host_kind == cielon_proto::SessionHostKind::OrgCloud {
            return true;
        }
        if !matches!(
            harness,
            HarnessId::Antigravity | HarnessId::Codex | HarnessId::ClaudeCode
        ) {
            return false;
        }
        // A Claude pin selects an OAuth login before the machine's API key.
        // Never refresh a token or invoke a plugin merely to classify a share.
        let accounts = self.inner.provider_accounts.get();
        if harness == HarnessId::ClaudeCode {
            let pinned = match accounts {
                Some(accounts) => accounts.has_claude_pin(chat_id),
                None => self.inner.repos.get().is_some_and(|repos| {
                    crate::AgentAccounts::persisted_claude_pin(repos.data_dir(), chat_id)
                }),
            };
            if pinned {
                return false;
            }
            #[cfg(test)]
            let probe = lock(&self.inner.provider_auth_test_override).clone();
            let oauth = env_has_non_empty(request, &|key| {
                #[cfg(test)]
                if let Some(probe) = &probe {
                    return probe.env.get(key).cloned();
                }
                std::env::var(key).ok()
            }, "CLAUDE_CODE_OAUTH_TOKEN");
            if oauth {
                return false;
            }
        }
        if let Some(broker) = self.inner.provider_broker.get()
            && !broker.excludes_personal_grant(harness).await
        {
            return false;
        }
        let local = || match harness {
            HarnessId::Antigravity => {
                let home = cielon_harness::acp::antigravity_home().ok();
                antigravity_uses_non_consumer_auth(host_kind, request, home.as_deref())
            }
            HarnessId::Codex => {
                let home = crate::repos::user_home_dir();
                codex_uses_non_consumer_auth(host_kind, request, home.as_deref())
            }
            HarnessId::ClaudeCode => claude_uses_non_consumer_auth(host_kind, request),
            _ => false,
        };
        #[cfg(not(test))]
        let non_consumer_local = local();
        #[cfg(test)]
        let non_consumer_local = match lock(&self.inner.provider_auth_test_override).clone() {
            Some(probe) => {
                let env = |key: &str| probe.env.get(key).cloned();
                match harness {
                    HarnessId::Antigravity => antigravity_uses_non_consumer_auth_with_env(
                        host_kind,
                        request,
                        probe.antigravity_home.as_deref(),
                        env,
                    ),
                    HarnessId::Codex => codex_uses_non_consumer_auth_with_env(
                        host_kind,
                        request,
                        probe.user_home.as_deref(),
                        env,
                    ),
                    HarnessId::ClaudeCode => claude_uses_non_consumer_auth_with_env(host_kind, request, env),
                    _ => false,
                }
            }
            None => local(),
        };
        if non_consumer_local
            || (harness == HarnessId::ClaudeCode
                && host_kind == cielon_proto::SessionHostKind::Local
                && accounts.is_some_and(|a| a.has_claude_api_key()))
        {
            return true;
        }
        if host_kind == cielon_proto::SessionHostKind::PersonalCloud
            && let Some(sessions) = self.sessions()
            && sessions
                .registry()
                .has_cloud_vault_credential(harness)
                .await
        {
            return true;
        }
        false
    }

    pub(crate) async fn owner_driven_reason_for_chat(
        &self,
        chat_id: &str,
        host_kind: cielon_proto::SessionHostKind,
        harness: HarnessId,
    ) -> Option<&'static str> {
        if host_kind == cielon_proto::SessionHostKind::OrgCloud {
            return None;
        }
        let reason = provider_owner_driven_reason(harness);
        if self
            .provider_has_non_consumer_auth(chat_id, host_kind, harness, None)
            .await
        {
            None
        } else {
            Some(reason)
        }
    }

    pub(crate) async fn provider_agent_delegation_rejection(
        &self,
        parent_chat_id: &str,
        target_chat_id: &str,
        target_harness: HarnessId,
    ) -> Option<String> {
        let rejection_msg = provider_shared_driver_tos_rejection(target_harness);
        let share = match self.shared_agent_origin(parent_chat_id) {
            Ok(Some((share, _))) => share,
            Ok(None) => return None,
            Err(reason) => return Some(reason.to_owned()),
        };
        if self
            .provider_has_non_consumer_auth(target_chat_id, share.host_kind, target_harness, None)
            .await
        {
            return None;
        }
        Some(rejection_msg.to_owned())
    }

    pub(crate) async fn provider_delegation_rejection_for_command(
        &self,
        child_chat_id: &str,
        payload: &SessionCommandPayload,
        origin: Option<&DelegatedOrigin>,
    ) -> Option<String> {
        let harness = match payload {
            SessionCommandPayload::Run { request, .. } => {
                self.harness_for_request(child_chat_id, request)
            }
            SessionCommandPayload::Steer { .. } => self
                .sessions()
                .and_then(|s| {
                    s.live_harness(child_chat_id)
                        .or_else(|| s.last_request(child_chat_id).and_then(|r| r.harness))
                })
                .unwrap_or_else(|| self.harness_for(child_chat_id)),
            _ => return None,
        };
        let rejection_msg = provider_shared_driver_tos_rejection(harness);
        if let Some(origin) = origin {
            let Some(share) = self
                .org_sync()
                .and_then(|o| o.share_for(&origin.share_chat_id))
            else {
                return Some("Shared access has ended".into());
            };
            if origin.user_id != share.owner_user_id
                && !self
                    .provider_has_non_consumer_auth(child_chat_id, share.host_kind, harness, None)
                    .await
            {
                return Some(rejection_msg.to_owned());
            }
            return None;
        }
        self.provider_agent_delegation_rejection(child_chat_id, child_chat_id, harness)
            .await
    }

    async fn release_viewer_reservation_on_rejection(
        &self,
        chat_id: &str,
        verified_uid: Option<&str>,
        is_owner: bool,
        is_permanent_driver: bool,
        command_id: &str,
    ) {
        if is_owner || is_permanent_driver {
            return;
        }
        let Some(uid) = verified_uid else {
            return;
        };
        let Some(org) = self.org_sync().filter(|o| o.has_edge()) else {
            return;
        };
        org.release_command_reservation(chat_id, uid, command_id)
            .await;
    }

    async fn provider_shared_driver_rejection(
        &self,
        chat_id: &str,
        share: Option<&cielon_proto::ShareSummary>,
        verified_uid: Option<&str>,
        harness: HarnessId,
        request: Option<&cielon_proto::RunRequest>,
    ) -> Option<(SessionCommandStatus, Option<String>)> {
        let rejection_msg = provider_shared_driver_tos_rejection(harness);
        let share = share?;
        if verified_uid == Some(share.owner_user_id.as_str()) {
            return None;
        }
        if self
            .provider_has_non_consumer_auth(chat_id, share.host_kind, harness, request)
            .await
        {
            return None;
        }
        Some((SessionCommandStatus::Rejected, Some(rejection_msg.into())))
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver_prompt(
        &self,
        sessions: &SessionsEngine,
        handle: &Arc<ChatDocHandle>,
        command_id: &str,
        issued_by: &str,
        prompt: &str,
        message_id: Option<String>,
        issued_at: i64,
        share: Option<&cielon_proto::ShareSummary>,
        verified_uid: Option<String>,
        verified_name: Option<String>,
        is_owner: bool,
        is_permanent_driver: bool,
        is_shared_multi: bool,
        delegated_origin: Option<DelegatedOrigin>,
        is_local_owner_entry: bool,
    ) -> Result<(SessionCommandStatus, Option<String>), EngineError> {
        let chat_id = &handle.chat_id;
        let steer_request = if !is_owner || delegated_origin.is_some() {
            self.request_from_chat_row(chat_id, prompt)
        } else {
            sessions
                .last_request(chat_id)
                .or_else(|| self.request_from_chat_row(chat_id, prompt))
        };
        let fallback = steer_request
            .as_ref()
            .map(|req| self.harness_for_request(chat_id, req))
            .unwrap_or_else(|| self.harness_for(chat_id));
        let (provider_share, provider_uid) = if let Some(origin) = delegated_origin.as_ref() {
            let Some(source) = self
                .org_sync()
                .and_then(|o| o.share_for(&origin.share_chat_id))
            else {
                return Ok((
                    SessionCommandStatus::Rejected,
                    Some("Shared access has ended".into()),
                ));
            };
            (Some(source), Some(origin.user_id.clone()))
        } else {
            (share.cloned(), verified_uid.clone())
        };
        // Authorize both the live steer and its fallback before a one-turn
        // grant is spent. Dispatch the same checked request if steering fails.
        for steer_harness in sessions
            .live_harness(chat_id)
            .into_iter()
            .filter(|id| *id != fallback)
            .chain([fallback])
        {
            if let Some(rejected) = self
                .provider_shared_driver_rejection(
                    chat_id,
                    provider_share.as_ref(),
                    provider_uid.as_deref(),
                    steer_harness,
                    steer_request.as_ref(),
                )
                .await
            {
                self.release_viewer_reservation_on_rejection(
                    chat_id,
                    verified_uid.as_deref(),
                    is_owner,
                    is_permanent_driver,
                    command_id,
                )
                .await;
                return Ok(rejected);
            }
        }
        let raw_prompt = self.resolve_prompt_attachments(prompt);
        let speaker = verified_name.clone().or_else(|| verified_uid.clone());
        let effective_message_id = message_id
            .or_else(|| verified_uid.as_ref().map(|_| command_id.to_owned()));
        let unsteerable_turn =
            sessions.turn_in_flight(chat_id) && !sessions.live_run_steerable(chat_id);
        let defer_for_update = sessions.live_run_update_pending(chat_id);
        if !raw_prompt.trim().is_empty()
            && (unsteerable_turn
                || defer_for_update
                || sessions.defers_to_turn_end(chat_id, None))
        {
            if let Some(rejected) =
                self.enforce_and_record_navigator_steer_fallback(sessions, chat_id)?
            {
                return Ok(rejected);
            }
            if let Some(share_ref) = share
                && let Err(rejected) = self
                    .authorize_shared_command_grant(
                        chat_id,
                        share_ref,
                        verified_uid.as_deref(),
                        is_owner,
                        is_permanent_driver,
                        command_id,
                        "reserve",
                        cielon_proto::CommandAuthorKind::Steer,
                    )
                    .await
            {
                return Ok(rejected);
            }
            let id = effective_message_id.unwrap_or_else(new_id);
            handle.record_queued_author_with_command(
                &id,
                verified_uid,
                verified_name,
                Some(command_id.to_owned()),
            );
            if let Some(origin) = delegated_origin {
                self.record_delegated_message_origin(chat_id, &id, origin);
            }
            self.hold_until_turn_end(
                handle,
                &id,
                &raw_prompt,
                issued_by,
                issued_at,
                true,
                None,
                is_local_owner_entry,
            )?;
            if defer_for_update {
                self.drain_queue(handle).await;
                return Ok((
                    SessionCommandStatus::Applied,
                    Some("held until the agent update finishes".into()),
                ));
            }
            return Ok((
                SessionCommandStatus::Applied,
                Some("held until the turn ends".into()),
            ));
        }
        let has_live_or_fallback = sessions.turn_in_flight(chat_id) || steer_request.is_some();
        if !has_live_or_fallback {
            return Ok((
                SessionCommandStatus::Rejected,
                Some("no live run and no prior run config".into()),
            ));
        }
        if let Some(share_ref) = share
            && let Err(rejected) = self
                .authorize_shared_command_grant(
                    chat_id,
                    share_ref,
                    verified_uid.as_deref(),
                    is_owner,
                    is_permanent_driver,
                    command_id,
                    "dispatch",
                    cielon_proto::CommandAuthorKind::Steer,
                )
                .await
        {
            return Ok(rejected);
        }
        let human_ctx = Self::collect_pending_human_context(handle);
        if !sessions.live_run_update_pending(chat_id)
            && let Some(mid) = effective_message_id.as_deref()
            && let Err(err) = handle.write_user_message_with_author(
                mid,
                &raw_prompt,
                issued_at.min(now_ms()),
                verified_uid.as_deref(),
                verified_name.as_deref(),
            )
        {
            tracing::warn!(chat = %chat_id, error = %err, "canonical user-message write failed");
        }
        let harness_prompt = Self::prepend_human_context(
            &Self::format_speaker_prompt(&raw_prompt, speaker.as_deref(), is_shared_multi),
            human_ctx.as_deref(),
        );
        let prev_author = self.snapshot_turn_author(chat_id);
        if let Some(origin) = delegated_origin.as_ref() {
            self.record_turn_author(
                chat_id,
                Some(&origin.user_id),
                Some(&origin.share_chat_id),
            );
        } else {
            self.record_turn_author(chat_id, verified_uid.as_deref(), None);
        }
        match sessions
            .steer_now(
                chat_id,
                &harness_prompt,
                Vec::new(),
                effective_message_id.clone(),
                issued_at,
            )
            .await
        {
            Ok(SteerOutcome::Accepted) => {
                handle.queue_paused.store(false, Ordering::Release);
                Ok((SessionCommandStatus::Applied, None))
            }
            Ok(SteerOutcome::NotSteerable) => {
                if let Some(rejected) =
                    self.enforce_and_record_navigator_steer_fallback(sessions, chat_id)?
                {
                    self.restore_turn_author(chat_id, prev_author);
                    return Ok(rejected);
                }
                if let Some(mid) = effective_message_id.as_deref() {
                    handle.write_user_message_with_author(
                        mid,
                        &raw_prompt,
                        issued_at.min(now_ms()),
                        verified_uid.as_deref(),
                        verified_name.as_deref(),
                    )?;
                }
                let Some(mut request) = steer_request else {
                    self.restore_turn_author(chat_id, prev_author);
                    return Ok((
                        SessionCommandStatus::Rejected,
                        Some("no live run and no prior run config".into()),
                    ));
                };
                request.prompt = harness_prompt;
                request.resume = None;
                request.attachments = Vec::new();
                let harness = self.harness_for_request(chat_id, &request);
                self.dispatch_with_source_context(
                    sessions,
                    chat_id,
                    harness,
                    request,
                    effective_message_id,
                )
                .await?;
                handle.queue_paused.store(false, Ordering::Release);
                Ok((
                    SessionCommandStatus::Applied,
                    Some("queued as new turn".into()),
                ))
            }
            Ok(SteerOutcome::DeferredByUpdate) => {
                self.restore_turn_author(chat_id, prev_author);
                if let Some(rejected) =
                    self.enforce_and_record_navigator_steer_fallback(sessions, chat_id)?
                {
                    return Ok(rejected);
                }
                let id = effective_message_id.unwrap_or_else(new_id);
                handle.record_queued_author_with_command(
                    &id,
                    verified_uid,
                    verified_name,
                    Some(command_id.to_owned()),
                );
                if let Some(origin) = delegated_origin {
                    self.record_delegated_message_origin(chat_id, &id, origin);
                }
                self.hold_until_turn_end(
                    handle,
                    &id,
                    &raw_prompt,
                    issued_by,
                    issued_at,
                    true,
                    None,
                    is_local_owner_entry,
                )?;
                self.drain_queue(handle).await;
                Ok((
                    SessionCommandStatus::Applied,
                    Some("held until the agent update finishes".into()),
                ))
            }
            Err(err) => {
                self.restore_turn_author(chat_id, prev_author);
                Err(err)
            }
        }
    }

    async fn capture_source_context(&self, cwd: &str) -> Option<ConversationSourceContext> {
        let repos = self.inner.repos.get()?;
        let path = Path::new(cwd);
        let (identity, branch, head_sha) = tokio::join!(
            repos.checkout_identity(path),
            repos.current_branch(path),
            repos.head_sha(path),
        );
        let identity = identity.ok()?;
        let branch = branch.ok()?;
        let head_sha = head_sha.ok().flatten();
        Some(ConversationSourceContext {
            checkout_id: identity.id,
            repo_root: identity.root.to_string_lossy().into_owned(),
            cwd: cwd.to_string(),
            branch,
            head_sha,
            observed_at: chrono::Utc::now(),
        })
    }

    pub(crate) async fn dispatch_with_source_context(
        &self,
        sessions: &SessionsEngine,
        chat_id: &str,
        harness: HarnessId,
        request: cielon_proto::RunRequest,
        message_id: Option<String>,
    ) -> Result<String, EngineError> {
        if self.workspace().is_some() {
            let host = self.clone();
            let chat_id = chat_id.to_owned();
            let cwd = request.cwd.clone();
            self.spawn_worker(async move {
                if let Some(workspace) = host.workspace()
                    && let Some(context) = host.capture_source_context(&cwd).await
                    && let Err(err) = workspace.set_chat_source_context(&chat_id, &context)
                {
                    tracing::warn!(chat = %chat_id, error = %err, "conversation source stamp failed");
                }
                tracing::debug!(target: "first_word", chat = %chat_id, "source context: stamped");
            });
        }
        let mut request = request;
        if matches!(harness, HarnessId::ClaudeCode | HarnessId::Codex)
            && self.shared_non_owner_origin_for_chat(chat_id).is_some()
        {
            request.env.insert(SHARED_DRIVER_ENV.into(), "1".into());
        }
        sessions
            .dispatch(chat_id, harness, request, message_id)
            .await
    }

    async fn materialize_worktree(
        &self,
        chat_id: &str,
        spec: &cielon_proto::WorktreeSpec,
    ) -> Result<(String, Option<cielon_proto::Worktree>), EngineError> {
        let repos = self
            .inner
            .repos
            .get()
            .ok_or_else(|| EngineError::Other("repos engine not wired".into()))?;
        if let Some(ws) = self.workspace()
            && let Ok(Some(chat)) = ws.chat(chat_id)
            && let Some(cwd) = chat.cwd
        {
            let _access = repos
                .storage()
                .for_path(std::path::Path::new(&cwd), false)
                .await?;
            if crate::workspace_host::linked_worktree_root(std::path::Path::new(&cwd)).is_some_and(
                |root| same_file::is_same_file(&root, &spec.repo_path).unwrap_or(false),
            ) {
                tracing::info!(chat = %chat_id, cwd = %cwd, "worktree spec: reusing the chat's existing worktree");
                return Ok((cwd, None));
            }
        }
        let worktree = repos
            .create_worktree(std::path::Path::new(&spec.repo_path), &spec.base)
            .await?;
        tracing::info!(
            chat = %chat_id,
            path = %worktree.path,
            branch = %worktree.branch,
            "worktree materialized for run"
        );
        Ok((worktree.path.clone(), Some(worktree)))
    }

    fn complete_worktree_setup_handoff(
        &self,
        command_id: &str,
        chat_id: &str,
        spec: &cielon_proto::WorktreeSpec,
        fresh_worktree: Option<&cielon_proto::Worktree>,
    ) {
        let Some((project_actions, terminals)) = self.inner.project_action_runtime.get() else {
            return;
        };
        let outcome = match (spec.space_id.as_deref(), fresh_worktree) {
            (Some(space_id), Some(worktree)) => self
                .resolve_and_launch_worktree_setup(
                    project_actions,
                    terminals,
                    space_id,
                    spec,
                    worktree,
                )
                .unwrap_or_else(|err| ProjectActionSetupHandoff {
                    setup_action: None,
                    setup_error: Some(err.to_string()),
                }),
            _ => ProjectActionSetupHandoff {
                setup_action: None,
                setup_error: None,
            },
        };
        if let Some(run) = &outcome.setup_action {
            let _ = terminals.associate_chat(&run.terminal.id, chat_id);
        }
        project_actions.complete_setup_handoff(command_id, chat_id, outcome);
    }

    fn resolve_and_launch_worktree_setup(
        &self,
        project_actions: &ProjectActionsStore,
        terminals: &Terminals,
        space_id: &str,
        spec: &cielon_proto::WorktreeSpec,
        worktree: &cielon_proto::Worktree,
    ) -> Result<ProjectActionSetupHandoff, EngineError> {
        let workspace = self
            .workspace()
            .ok_or_else(|| EngineError::Other("workspace host not wired".into()))?;
        let space = workspace
            .space(space_id)?
            .ok_or_else(|| EngineError::Other("Project not found".into()))?;
        if space.device_id != self.inner.config.device_id {
            return Err(EngineError::Other(
                "Project belongs to another device".into(),
            ));
        }
        let project_root = std::fs::canonicalize(&space.path)?;
        let requested_root = std::fs::canonicalize(&spec.repo_path)?;
        if project_root != requested_root {
            return Err(EngineError::Other(
                "Project path does not match worktree repository".into(),
            ));
        }
        let setup_action = project_actions
            .setup_action(space_id, std::path::Path::new(&space.path))?
            .map(|action| {
                launch_project_setup_action(
                    terminals,
                    &action,
                    &project_root,
                    std::path::Path::new(&worktree.path),
                    120,
                    32,
                )
            })
            .transpose()?;
        Ok(ProjectActionSetupHandoff {
            setup_action,
            setup_error: None,
        })
    }

    pub(crate) fn request_from_chat_row(
        &self,
        chat_id: &str,
        prompt: &str,
    ) -> Option<cielon_proto::RunRequest> {
        let workspace = self.workspace()?;
        let chat = match workspace.chat(chat_id) {
            Ok(chat) => chat?,
            Err(err) => {
                tracing::warn!(chat = %chat_id, error = %err, "workspace chat read failed");
                return None;
            }
        };
        let config = chat.config;
        Some(cielon_proto::RunRequest {
            mcp: None,
            prompt: prompt.to_string(),
            harness: config.as_ref().map(|c| c.harness),
            model: config.as_ref().and_then(|c| c.model.clone()),
            reasoning: config.as_ref().and_then(|c| c.reasoning),
            model_options: config
                .as_ref()
                .map(|c| c.model_options.clone())
                .unwrap_or_default(),
            cwd: chat.cwd.unwrap_or_default(),
            sandbox: config
                .as_ref()
                .map(|c| c.sandbox)
                .unwrap_or(cielon_proto::SandboxLevel::WorkspaceWrite),
            auto_approve: false,
            access: config.as_ref().map(|c| c.access).unwrap_or_default(),
            plan: config.as_ref().is_some_and(|c| c.plan),
            code_mode: false,
            zeron_mcp_only: false,
            attachments: Vec::new(),
            resume: None,
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
        })
    }

    fn save_snapshot(&self, handle: &ChatDocHandle) {
        self.persist(handle, false);
    }

    fn save_snapshot_compacted(&self, handle: &ChatDocHandle) {
        self.persist(handle, true);
    }

    fn try_persist(&self, handle: &ChatDocHandle, compact: bool) -> Result<(), EngineError> {
        if handle.retired.load(Ordering::Relaxed) {
            let thin_on_disk = matches!(
                self.inner.store.snapshot_epoch(&handle.chat_id),
                Ok(epoch) if epoch >= crate::chat2_host::CHAT2_DOC_EPOCH
            );
            if thin_on_disk {
                return Err(EngineError::Other(format!(
                    "chat {} is retired on disk and cannot persist Mission Board updates",
                    handle.chat_id
                )));
            }
        }
        if let Some(persistence) = &handle.persistence {
            persistence.dirty(true);
            return if compact {
                persistence.try_compact_sync()
            } else {
                persistence.try_flush_sync()
            };
        }
        let bytes = handle.doc.export_snapshot()?;
        handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
        self.inner.store.save_snapshot(&handle.chat_id, &bytes)?;
        Ok(())
    }

    fn persist(&self, handle: &ChatDocHandle, compact: bool) {
        if handle.retired.load(Ordering::Relaxed) {
            let thin_on_disk = matches!(
                self.inner.store.snapshot_epoch(&handle.chat_id),
                Ok(epoch) if epoch >= crate::chat2_host::CHAT2_DOC_EPOCH
            );
            if thin_on_disk {
                return;
            }
        }
        if let Some(persistence) = &handle.persistence {
            if compact {
                persistence.compact_sync();
            } else {
                persistence.flush_sync();
            }
            return;
        }
        match handle.doc.export_snapshot() {
            Ok(bytes) => {
                handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
                if let Err(err) = self.inner.store.save_snapshot(&handle.chat_id, &bytes) {
                    tracing::warn!(chat = %handle.chat_id, error = %err, "snapshot save failed");
                }
            }
            Err(err) => {
                tracing::warn!(chat = %handle.chat_id, error = %err, "snapshot export failed");
            }
        }
    }

    pub(crate) fn persist_fork(&self, handle: &ChatDocHandle) -> Result<(), EngineError> {
        let bytes = handle.doc.export_snapshot()?;
        self.inner.store.save_snapshot(&handle.chat_id, &bytes)?;
        handle.snapshot_bytes.store(bytes.len(), Ordering::Relaxed);
        Ok(())
    }

    pub fn checkpoint_store(&self) -> bool {
        self.inner.store.flush_for_sleep()
    }

    pub fn store(&self) -> &Arc<DocsStore> {
        &self.inner.store
    }

    pub fn prepare_for_version_change(&self) {
        self.inner.store.stop_snapshot_deltas();
        self.flush_all();
        self.checkpoint_store();
    }

    pub fn flush_all(&self) {
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            self.save_snapshot_compacted(&handle);
        }
    }

    pub fn disconnect_edge(&self) {
        self.inner.edge_disconnected.store(true, Ordering::Release);
        let handles: Vec<_> = lock(&self.inner.handles).values().cloned().collect();
        for handle in handles {
            lock(&handle.chat2).take();
        }
    }
}

fn command_status_str(status: SessionCommandStatus) -> &'static str {
    match status {
        SessionCommandStatus::Pending => "pending",
        SessionCommandStatus::Applied => "applied",
        SessionCommandStatus::Rejected => "rejected",
        SessionCommandStatus::Expired => "expired",
        SessionCommandStatus::Superseded => "superseded",
        SessionCommandStatus::Cancelled => "cancelled",
    }
}

fn parse_command_status(raw: &str) -> Option<SessionCommandStatus> {
    match raw {
        "pending" => Some(SessionCommandStatus::Pending),
        "applied" => Some(SessionCommandStatus::Applied),
        "rejected" => Some(SessionCommandStatus::Rejected),
        "expired" => Some(SessionCommandStatus::Expired),
        "superseded" => Some(SessionCommandStatus::Superseded),
        "cancelled" => Some(SessionCommandStatus::Cancelled),
        _ => None,
    }
}

fn command_message_id(payload: &SessionCommandPayload) -> Option<&str> {
    match payload {
        SessionCommandPayload::Run { message_id, .. } => Some(message_id.as_str()),
        SessionCommandPayload::Steer { message_id, .. } => message_id.as_deref(),
        _ => None,
    }
}

fn interrupt_turn_context<'a>(
    entry: &SessionCommandEntry,
    commands: &[SessionCommandEntry],
    messages: &'a [Arc<SessionMessageEntry>],
) -> (Option<&'a str>, impl Fn(&str) -> bool + 'a) {
    let entry_pos = commands.iter().position(|c| c.id == entry.id);
    let earlier_prompt_ids: HashSet<String> = commands
        .iter()
        .enumerate()
        .filter(|(idx, other)| {
            if other.id == entry.id {
                return false;
            }
            let before_entry = match entry_pos {
                Some(pos) => *idx < pos,
                None => other.issued_at <= entry.issued_at || other.issued_by == entry.issued_by,
            };
            before_entry
                && (other.issued_at <= entry.issued_at || other.issued_by == entry.issued_by)
        })
        .filter_map(|(_, other)| command_message_id(&other.payload).map(str::to_string))
        .collect();

    let current_turn_id = messages
        .iter()
        .rev()
        .find(|m| !m.human_only)
        .map(|m| m.id.as_str());

    let turn_is_past = move |turn_id: &str| -> bool {
        let Some(idx) = messages.iter().position(|m| m.id == turn_id) else {
            return false;
        };
        let target = &messages[idx];
        if target.status == Some(MessageStatus::Streaming) {
            return false;
        }
        messages[idx + 1..].iter().any(|m| {
            !m.human_only
                && m.role == MessageRole::User
                && !earlier_prompt_ids.contains(&m.id)
        })
    };
    (current_turn_id, turn_is_past)
}

fn threshold_checkpoint_due(row_bytes: u64, row_count: u64, snapshot_bytes: u64) -> bool {
    const BASE_ROW_BYTES: u64 = 512 * 1024;
    const BASE_ROWS: u64 = 200;
    const MAX_ROW_BYTES: u64 = 2 * 1024 * 1024;
    const MAX_ROWS: u64 = 2_000;
    let byte_bound = (snapshot_bytes / 16).clamp(BASE_ROW_BYTES, MAX_ROW_BYTES);
    let row_bound = (snapshot_bytes / (64 * 1024)).clamp(BASE_ROWS, MAX_ROWS);
    row_bytes > byte_bound || row_count > row_bound
}

#[cfg(test)]
mod threshold_checkpoint_tests {
    use super::threshold_checkpoint_due as due;
    const MB: u64 = 1024 * 1024;

    #[test]
    fn small_chats_keep_the_original_bound() {
        for snapshot in [0, 100 * 1024, 4 * MB, 8 * MB] {
            assert!(!due(512 * 1024, 200, snapshot));
            assert!(due(512 * 1024 + 1, 0, snapshot));
            assert!(due(0, 201, snapshot));
        }
    }

    #[test]
    fn a_big_chat_waits_for_rows_worth_its_upload() {
        let whale = 47 * MB;
        assert!(!due(100 * 1024, 201, whale));
        assert!(!due(2 * MB, 752, whale));
        assert!(due(0, 753, whale));
        assert!(due(2 * MB + 1, 0, whale));
    }

    #[test]
    fn bounds_never_pass_the_rooms_alert_line() {
        assert!(due(2 * MB + 1, 0, 4096 * MB));
        assert!(due(0, 2_001, 4096 * MB));
        assert!(!due(2 * MB, 2_000, 4096 * MB));
    }
}

pub fn respond_input_prompt(
    questions: &[UserInputQuestion],
    answers: &[UserInputAnswer],
) -> String {
    let mut lines = vec!["Answering your earlier question:".to_string()];
    for answer in answers {
        let picked = answer.labels.join(", ");
        let question = questions
            .iter()
            .find(|q| q.id == answer.question_id)
            .map(|q| q.question.trim())
            .filter(|q| !q.is_empty());
        match question {
            Some(question) => lines.push(format!("{question} — {picked}")),
            None => lines.push(picked),
        }
    }
    lines.join("\n")
}

fn encode_part_segment(part_id: &str) -> String {
    let mut out = String::with_capacity(part_id.len());
    for byte in part_id.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod transfer_progress_tests {
    use super::{DocHost, DocHostConfig, TransferProgressGuard};
    use std::sync::Arc;

    fn host() -> (tempfile::TempDir, DocHost) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).expect("store opens"));
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "dev-test".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        (dir, host)
    }

    #[tokio::test]
    async fn open_async_fast_path_skips_opening_lock_and_cache_miss_runs_off_worker() {
        use std::sync::atomic::Ordering;

        let (_dir, host) = host();
        assert!(host.get_open("chat-fast").is_none());
        assert_eq!(host.inner.document_loads.load(Ordering::Relaxed), 0);

        // Cache miss loads via spawn_blocking and populates the handles map.
        let first = host.open_async("chat-fast").await.unwrap();
        assert!(host.get_open("chat-fast").is_some());
        assert_eq!(host.inner.document_loads.load(Ordering::Relaxed), 1);

        // Hold the global `opening` mutex (simulating another chat doing slow SQLite + Loro
        // compaction) and verify open_async fast-path returns the cached handle immediately
        // without blocking on `opening` or reloading from SQLite.
        let opening_guard = super::lock(&host.inner.opening);
        let fast = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            host.open_async("chat-fast"),
        )
        .await
        .expect("open_async cache hit must not wait on global opening mutex")
        .unwrap();
        assert!(Arc::ptr_eq(&first, &fast));
        assert_eq!(host.inner.document_loads.load(Ordering::Relaxed), 1);

        // A cache miss while `opening` is held must run on spawn_blocking so async tasks on
        // the Tokio worker keep making progress concurrently.
        let miss_host = host.clone();
        let miss_task = tokio::spawn(async move { miss_host.open_async("chat-cold").await });
        tokio::task::yield_now().await;
        // Another async task runs freely while `miss_task` waits on `opening` inside spawn_blocking.
        let still_fast = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            host.open_async("chat-fast"),
        )
        .await
        .expect("async worker must not starve while cache miss waits on opening")
        .unwrap();
        assert!(Arc::ptr_eq(&first, &still_fast));
        assert!(!miss_task.is_finished());

        drop(opening_guard);
        let cold = tokio::time::timeout(std::time::Duration::from_secs(2), miss_task)
            .await
            .expect("cache miss should finish once opening lock is released")
            .unwrap()
            .unwrap();
        assert_eq!(cold.chat_id(), "chat-cold");
        assert!(host.get_open("chat-cold").is_some());
        assert_eq!(host.inner.document_loads.load(Ordering::Relaxed), 2);

        // purge_chat_async removes the open handle and deletes its snapshot off the worker thread.
        host.purge_chat_async("chat-cold").await;
        assert!(host.get_open("chat-cold").is_none());
    }

    #[tokio::test]
    async fn a_commit_in_a_watched_whale_costs_what_it_changed() {
        let (_dir, host) = host();
        let source = cielon_doc::SessionDoc::init("watched-whale").unwrap();
        for i in 0..3000 {
            source
                .push_message(&cielon_doc::SessionMessageEntry {
                    id: format!("row-{i}"),
                    role: cielon_doc::MessageRole::User,
                    parts: vec![cielon_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                    author_user_id: None,
                    author_name: None,
                    human_only: false,
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("watched-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let handle = host.open("watched-whale").unwrap();
        let start = std::time::Instant::now();
        let rx = handle.watch_messages();
        let attach = start.elapsed();
        assert_eq!(rx.borrow().entries.len(), 3000);

        let mut writer = cielon_doc::SegmentWriter::begin(handle.doc(), "reply", "dev-test", 1).unwrap();
        let mut commits = std::time::Duration::ZERO;
        for n in 1..=5 {
            let words = "streamed ".repeat(n);
            writer
                .sync(&[cielon_doc::MessagePart::Text { id: "t".into(), text: words.clone() }])
                .unwrap();
            let start = std::time::Instant::now();
            handle.publish_messages_if_watched();
            commits += start.elapsed();
            let published = rx.borrow().entries.clone();
            assert_eq!(published.len(), 3001);
            assert_eq!(
                published.last().unwrap().parts,
                vec![cielon_doc::MessagePart::Text { id: "t".into(), text: words }],
            );
        }
        let commit = commits / 5;
        eprintln!("watched whale: attach {attach:?}, a commit {commit:?}");
        assert!(
            commit * 5 < attach,
            "a commit ({commit:?}) should cost far less than reading the whole chat ({attach:?})"
        );
        let published: Vec<_> = rx.borrow().entries.iter().map(|e| (**e).clone()).collect();
        assert_eq!(handle.doc().read_entries_whole().unwrap(), published);
    }

    #[tokio::test]
    async fn waiting_messages_in_a_whale_cost_what_waits() {
        let (_dir, host) = host();
        let source = cielon_doc::SessionDoc::init("waiting-whale").unwrap();
        for i in 0..3000 {
            source
                .push_message(&cielon_doc::SessionMessageEntry {
                    id: format!("row-{i}"),
                    role: cielon_doc::MessageRole::User,
                    parts: vec![cielon_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                    author_user_id: None,
                    author_name: None,
                    human_only: false,
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("waiting-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let handle = host.open("waiting-whale").unwrap();
        let start = std::time::Instant::now();
        let whole = handle.doc().read_entries_whole().unwrap();
        let read = start.elapsed();
        assert_eq!(whole.len(), 3000);
        assert!(host.waiting_messages("waiting-whale").unwrap().is_empty());
        let start = std::time::Instant::now();
        for _ in 0..5 {
            assert!(host.waiting_messages("waiting-whale").unwrap().is_empty());
        }
        let each = start.elapsed() / 5;
        eprintln!("waiting whale: whole read {read:?}, waiting_messages {each:?}");
        assert!(each * 5 < read, "waiting_messages ({each:?}) should cost far less than a whole read ({read:?})");
    }

    #[tokio::test]
    async fn whale_snapshot_opens_and_reopens_without_network() {
        let (_dir, host) = host();
        let source = cielon_doc::SessionDoc::init("persisted-whale").unwrap();
        for i in 0..2000 {
            source
                .push_message(&cielon_doc::SessionMessageEntry {
                    id: format!("row-{i}"),
                    role: cielon_doc::MessageRole::User,
                    parts: vec![cielon_doc::MessagePart::Text {
                        id: "text".into(),
                        text: "x".repeat(2048),
                    }],
                    created_at: i,
                    device_id: "remote".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                    author_user_id: None,
                    author_name: None,
                    human_only: false,
                })
                .unwrap();
        }
        host.inner
            .store
            .save_snapshot_with_cursor("persisted-whale", &source.export_snapshot().unwrap(), 0, 2)
            .unwrap();
        drop(source);
        let start = std::time::Instant::now();
        let handle = host.open("persisted-whale").unwrap();
        let rx = handle.watch_messages();
        assert_eq!(rx.borrow().entries.len(), 2000);
        eprintln!("offline whale cold open: {:?}", start.elapsed());
        drop(rx);
        handle.publish_messages_if_watched();
        let start = std::time::Instant::now();
        assert_eq!(handle.watch_messages().borrow().entries.len(), 2000);
        eprintln!("offline whale rebuilt mirror: {:?}", start.elapsed());
    }

    #[tokio::test]
    async fn transcript_attach_and_unwatched_clear_share_a_critical_section() {
        let (_dir, host) = host();
        let handle = host.open("cached").unwrap();
        handle
            .write_user_message("row", "locally persisted transcript", 0)
            .unwrap();
        let rx = handle.watch_messages();
        assert_eq!(rx.borrow().entries.len(), 1);
        drop(rx);

        let guard = super::lock(&handle.transcript_import);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_handle = handle.clone();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            worker_handle.publish_messages_if_watched();
            done_tx.send(()).unwrap();
        });
        started_rx.recv().unwrap();
        let result = done_rx.recv_timeout(std::time::Duration::from_millis(100));
        let rx = handle.messages_tx.subscribe();
        drop(guard);
        worker.join().unwrap();
        assert!(
            matches!(result, Err(std::sync::mpsc::RecvTimeoutError::Timeout)),
            "unwatched clear escaped attach's critical section"
        );
        assert_eq!(rx.borrow().entries.len(), 1, "no empty reset after attach");
        drop(rx);
        handle.publish_messages_if_watched();
        assert!(handle.messages_tx.borrow().entries.is_empty());
        assert_eq!(
            handle.watch_messages().borrow().entries.len(),
            1,
            "offline reopen rebuilds from local content"
        );
    }

    #[test]
    fn set_upserts_by_upload_id_and_clear_retires_only_its_entry() {
        let (_dir, host) = host();
        let rx = host.watch_transfers();
        assert!(rx.borrow().is_empty());

        host.transfer_progress_set("u1", "a.png", 0, 1_000);
        host.transfer_progress_set("u2", "b.png", 0, 400);
        host.transfer_progress_set("u1", "a.png", 300, 1_000);
        let snapshot = rx.borrow().clone();
        assert_eq!(snapshot.len(), 2, "upsert must not duplicate u1");
        let u1 = snapshot.iter().find(|t| t.upload_id == "u1").unwrap();
        assert_eq!((u1.done, u1.total), (300, 1_000));

        host.transfer_progress_clear("u1");
        let snapshot = rx.borrow().clone();
        assert_eq!(snapshot.len(), 1, "u2 must survive u1's retirement");
        assert_eq!(snapshot[0].upload_id, "u2");
    }

    #[test]
    fn guard_retires_the_entry_on_every_exit_path() {
        let (_dir, host) = host();
        let rx = host.watch_transfers();
        host.transfer_progress_set("u1", "a.png", 0, 9);
        {
            let _guard = TransferProgressGuard {
                host: &host,
                upload_id: "u1",
            };
            assert_eq!(rx.borrow().len(), 1);
        }
        assert!(
            rx.borrow().is_empty(),
            "a failed attempt must not leave a phantom ring behind"
        );
    }

    #[test]
    fn late_subscriber_sees_current_set_first() {
        let (_dir, host) = host();
        host.transfer_progress_set("u1", "a.png", 750, 1_000);
        let rx = host.watch_transfers();
        assert_eq!(rx.borrow().len(), 1);
        assert_eq!(rx.borrow()[0].done, 750);
    }
}

#[cfg(test)]
mod source_context_tests {
    use super::{DocHost, DocHostConfig};
    use std::process::Command;
    use std::sync::Arc;

    fn git(repo: &std::path::Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    #[tokio::test]
    async fn capture_source_context_reads_the_dispatch_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-b", "feature/captured"]);
        git(&repo, &["config", "user.name", "Zeron Test"]);
        git(&repo, &["config", "user.email", "zeron@example.com"]);
        std::fs::write(repo.join("README.md"), "capture\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "capture"]);

        let store =
            Arc::new(cielon_sync::DocsStore::open(dir.path().join("docs")).expect("store opens"));
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "device-a".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        host.set_repos(crate::repos::Repos::new(
            &dir.path().join("data"),
            "device-a",
        ));

        let context = host
            .capture_source_context(repo.to_str().unwrap())
            .await
            .expect("source context");
        assert_eq!(context.branch, "feature/captured");
        assert_eq!(context.cwd, repo.to_string_lossy());
        assert_eq!(
            context.repo_root,
            repo.canonicalize().unwrap().to_string_lossy()
        );
        assert!(context.head_sha.is_some());
        assert!(!context.checkout_id.is_empty());
    }
}

#[cfg(test)]
mod degrade_grace_tests {
    use super::{DEGRADE_GRACE, DegradeGrace, GraceKey};
    use std::time::{Duration, Instant};

    #[test]
    fn blips_shorter_than_the_grace_never_report() {
        let mut g = DegradeGrace::default();
        let t0 = Instant::now();
        assert!(!g.degraded(GraceKey::Chat("c1"), true, t0));
        assert!(!g.degraded(GraceKey::Chat("c1"), true, t0 + Duration::from_millis(300)));
        assert!(!g.degraded(GraceKey::Chat("c1"), false, t0 + Duration::from_millis(600)));
        assert!(!g.degraded(GraceKey::Chat("c1"), true, t0 + Duration::from_secs(10)));
    }

    #[test]
    fn persistent_degradation_reports_after_the_grace_and_clears_instantly() {
        let mut g = DegradeGrace::default();
        let t0 = Instant::now();
        assert!(!g.degraded(GraceKey::Registry, true, t0));
        assert!(!g.degraded(GraceKey::Registry, true, t0 + DEGRADE_GRACE / 2));
        assert!(g.degraded(GraceKey::Registry, true, t0 + DEGRADE_GRACE));
        assert!(g.degraded(GraceKey::Registry, true, t0 + DEGRADE_GRACE * 3));
        assert!(!g.degraded(GraceKey::Registry, false, t0 + DEGRADE_GRACE * 4));
    }

    #[test]
    fn sources_are_independent_and_closed_chats_are_dropped() {
        let mut g = DegradeGrace::default();
        let t0 = Instant::now();
        assert!(!g.degraded(GraceKey::Chat("gone"), true, t0));
        assert!(!g.degraded(GraceKey::OsPath, true, t0));
        g.retain_chats(|id| id != "gone");
        assert!(g.chats.is_empty());
        assert!(g.degraded(GraceKey::OsPath, true, t0 + DEGRADE_GRACE));
    }

    #[tokio::test]
    async fn dormant_chat_clears_old_degradation_before_reconnection() {
        use super::{DocHost, DocHostConfig, EdgeConfig, lock};
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        use cielon_proto::{ChatSyncState, HarnessId};

        let dir = tempfile::tempdir().unwrap();
        let host = DocHost::new(
            Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap()),
            DocHostConfig {
                device_id: "local".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("dormant").unwrap();
        lock(&host.inner.connectivity_grace)
            .chats
            .insert("dormant".into(), Instant::now() - DEGRADE_GRACE * 2);

        let dormant = host.compute_connectivity();
        assert_eq!(dormant.chats[0].sync_state, ChatSyncState::Local);
        assert!(dormant.chats[0].connected);
        assert!(!dormant.chats[0].delivery_live);
        assert!(
            !lock(&host.inner.connectivity_grace)
                .chats
                .contains_key("dormant")
        );

        handle.sync_requested.store(true, Ordering::Release);
        let waking = host.compute_connectivity();
        assert_eq!(waking.chats[0].sync_state, ChatSyncState::Waiting);
        assert!(waking.chats[0].connected);
        assert!(!waking.chats[0].delivery_live);

        lock(&host.inner.connectivity_grace)
            .chats
            .insert("dormant".into(), Instant::now() - DEGRADE_GRACE);
        assert!(!host.compute_connectivity().chats[0].connected);

        handle.sync_started.store(true, Ordering::Release);
        handle.sync_requested.store(false, Ordering::Release);
        let active = host.compute_connectivity();
        assert_eq!(active.chats[0].sync_state, ChatSyncState::Connecting);
        assert!(!active.chats[0].connected);
        assert!(!active.chats[0].delivery_live);
        host.shutdown_workers().await;
    }
}

#[cfg(test)]
mod part_segment_tests {
    use super::encode_part_segment;

    #[test]
    fn hash_and_colon_are_escaped_unreserved_pass_through() {
        assert_eq!(encode_part_segment("m1#c1"), "m1%23c1");
        assert_eq!(encode_part_segment("tool:call_9"), "tool%3Acall_9");
        assert_eq!(encode_part_segment("plain-id_0.diff~"), "plain-id_0.diff~");
    }
}

#[cfg(test)]
mod queued_message_prompt_tests {
    use super::{ATTACHMENT_ONLY_PROMPT, ATTACHMENT_PROMPT_HEADER, queued_message_prompt};

    #[test]
    fn dispatch_adds_the_attachment_transport_to_visible_queue_text() {
        let paths = vec!["/tmp/image.png".to_string()];
        assert_eq!(
            queued_message_prompt("inspect this", &paths),
            format!("inspect this\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png")
        );
    }

    #[test]
    fn legacy_expanded_rows_are_not_expanded_twice() {
        let paths = vec!["/tmp/image.png".to_string()];
        let legacy = format!("inspect this\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png");
        assert_eq!(queued_message_prompt(&legacy, &paths), legacy);
    }

    #[test]
    fn attachment_only_rows_get_a_non_empty_prompt_body() {
        let paths = vec!["/tmp/image.png".to_string()];
        assert_eq!(
            queued_message_prompt("", &paths),
            format!("{ATTACHMENT_ONLY_PROMPT}\n\n{ATTACHMENT_PROMPT_HEADER}\n- /tmp/image.png")
        );
    }
}

const ROLLED_BACK_NOTE: &str =
    "The Cloud machine stopped during this turn and lost its place. Send a message to continue.";

async fn chat_task(host: DocHost, weak: Weak<ChatDocHandle>, mut changed_rx: watch::Receiver<u64>) {
    let control_host = host.clone();
    let control_weak = weak.clone();
    let mut control_changes = changed_rx.clone();
    host.spawn_worker(async move {
        loop {
            let Some(handle) = control_weak.upgrade() else {
                break;
            };
            control_host.drain_command_kind(&handle, true).await;
            drop(handle);
            if control_changes.changed().await.is_err() {
                break;
            }
        }
    });
    if crate::runner::session().is_some() {
        let settling = host.clone();
        let settling_weak = weak.clone();
        host.spawn_worker(async move { settling.settle_rolled_back_turn(settling_weak).await });
    }
    {
        let Some(handle) = weak.upgrade() else { return };
        host.drain_commands(&handle).await;
        host.drain_queue(&handle).await;
    }
    let mut save_deadline: Option<tokio::time::Instant> = None;
    loop {
        let sleep_until = save_deadline.unwrap_or_else(tokio::time::Instant::now);
        tokio::select! {
            changed = changed_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let Some(handle) = weak.upgrade() else { break };
                let publishing = handle.clone();
                let published = tokio::task::spawn_blocking(move || {
                    publishing.publish_messages_if_watched();
                    publishing.publish_queue();
                });
                host.drain_commands(&handle).await;
                host.drain_queue(&handle).await;
                let _ = published.await;
                if save_deadline.is_none() {
                    save_deadline = Some(
                        tokio::time::Instant::now()
                            + std::time::Duration::from_millis(SNAPSHOT_DEBOUNCE_MS),
                    );
                }
            }
            _ = tokio::time::sleep_until(sleep_until), if save_deadline.is_some() => {
                save_deadline = None;
                let Some(handle) = weak.upgrade() else { break };
                if handle.persistence.is_none() { host.save_snapshot(&handle); }
                host.chat2_maintenance(&handle).await;
                host.evict_over_budget();
            }
        }
    }
}

#[cfg(test)]
mod publication_eviction_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_clean_stop_leaves_zero_snapshot_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let ids = ["one", "two", "three"];
        let handles: Vec<_> = ids.iter().map(|id| host.open_local(id).unwrap()).collect();
        let edit = |round: usize| {
            for handle in &handles {
                let text = handle.doc.doc().get_text("body");
                text.insert(text.len_unicode(), &format!("round {round} ")).unwrap();
                handle.doc.doc().commit();
                handle.persistence.as_ref().unwrap().flush_sync();
            }
        };
        let deltas = || ids.iter().map(|id| store.snapshot_delta_stats(id).unwrap().0).sum::<u64>();
        for round in 0..3 {
            edit(round);
        }
        assert!(deltas() > 0, "the fixture made no deltas");
        host.flush_all();
        assert_eq!(deltas(), 0, "a clean stop left deltas behind");
        for handle in &handles {
            let (bytes, _, _) = store.load_snapshot_with_cursor(&handle.chat_id).unwrap().unwrap();
            let loaded = loro::LoroDoc::new();
            loaded.import(&bytes).unwrap();
            assert_eq!(loaded.get_deep_value(), handle.doc.doc().get_deep_value());
        }
        edit(3);
        assert!(deltas() > 0, "deltas resume after a clean stop that didn't end the process");
        host.prepare_for_version_change();
        assert_eq!(deltas(), 0, "a restart into another version left deltas behind");
        edit(4);
        edit(5);
        assert_eq!(deltas(), 0);
        drop(handles);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn wakeup_handoff_waits_for_snapshot_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open_local("receipt").unwrap();
        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch("CREATE TRIGGER no_snapshot BEFORE INSERT ON snapshots BEGIN SELECT RAISE(FAIL,'disk unavailable'); END;").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "received before crash")
            .unwrap();
        handle.doc.doc().commit();
        assert!(
            !host.wakeup_is_durable(&handle),
            "cannot retire receipt while snapshot is only in memory"
        );
        tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;
        assert!(!host.wakeup_is_durable(&handle));
        db.execute_batch("DROP TRIGGER no_snapshot;").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !host.wakeup_is_durable(&handle) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("receipt retires once the snapshot is on disk");
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_wake_check_never_saves_on_the_schedulers_thread() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open_local("streaming").unwrap();
        let persistence = handle.persistence.clone().expect("chat2 persister");
        let text = handle.doc.doc().get_text("body");
        text.insert(0, "streamed after catch-up").unwrap();
        handle.doc.doc().commit();
        let before = persistence.saves();
        for _ in 0..3 {
            let _ = host.wakeup_is_durable(&handle);
            assert_eq!(persistence.saves(), before, "the check saved on the caller's thread");
        }
        text.insert(text.len_unicode(), " more").unwrap();
        handle.doc.doc().commit();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !host.wakeup_is_durable(&handle) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a streaming chat's wake still retires");
        assert!(persistence.saves() - before <= 2);
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_disk_writes_pin_edits_and_resume_admission_after_recovery() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("failed").unwrap();
        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch("CREATE TRIGGER injected_disk_failure BEFORE INSERT ON chat_outbox WHEN NEW.doc_id='failed' BEGIN SELECT RAISE(FAIL,'injected disk failure'); END;").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "must survive a failed write")
            .unwrap();
        handle.doc.doc().commit();
        let other = host.open("waiting-for-storage").unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        assert_eq!(
            host.chat_sync_state("failed"),
            cielon_proto::ChatSyncState::StorageError
        );
        assert!(!other.sync_started.load(Ordering::Acquire));
        assert!(host.pinned(&handle));
        db.execute_batch("DROP TRIGGER injected_disk_failure;")
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while handle.publication_failed.load(Ordering::Acquire)
                || !other.sync_started.load(Ordering::Acquire)
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(lock(&handle.chat2_pending_local).is_empty());
        host.shutdown_workers().await;
        let reopened = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        assert_eq!(
            reopened
                .open_local("failed")
                .unwrap()
                .doc
                .doc()
                .get_text("body")
                .to_string(),
            "must survive a failed write"
        );
        reopened.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_checkpoint_obligation_write_is_retried_into_rejected_outbox() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("failed-big").unwrap();
        let ordinary_before = store
            .pending_non_rejected_chat_updates("failed-big")
            .unwrap()
            .len();
        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch("CREATE TRIGGER injected_checkpoint_failure BEFORE INSERT ON chat_outbox WHEN NEW.doc_id='failed-big' BEGIN SELECT RAISE(FAIL,'injected checkpoint failure'); END;").unwrap();

        let mut seed = 0x1234_5678_9abc_def0u64;
        let payload: String = (0..1_500_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (33 + (seed % 90) as u8) as char
            })
            .collect();
        handle
            .doc
            .doc()
            .get_map("large")
            .insert("value", payload)
            .unwrap();
        handle.doc.doc().commit();

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(handle.publication_failed.load(Ordering::Acquire));
        assert!(
            lock(&handle.chat2_pending_local)
                .iter()
                .any(|entry| entry.kind == PendingLocalKind::Checkpoint),
            "failed checkpoint obligation must be retained for scheduler retry"
        );
        assert!(store.rejected_chat_updates("failed-big").unwrap().is_empty());

        db.execute_batch("DROP TRIGGER injected_checkpoint_failure;")
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while handle.publication_failed.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        assert!(lock(&handle.chat2_pending_local).is_empty());
        assert_eq!(
            store
                .pending_non_rejected_chat_updates("failed-big")
                .unwrap()
                .len(),
            ordinary_before,
            "checkpoint obligation must never be retried as an ordinary row"
        );
        assert_eq!(store.rejected_chat_updates("failed-big").unwrap().len(), 1);
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_relay_import_checkpoint_obligation_is_retried_by_scheduler() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("failed-relay").unwrap();
        let ordinary_before = store
            .pending_non_rejected_chat_updates("failed-relay")
            .unwrap()
            .len();
        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch("CREATE TRIGGER injected_relay_checkpoint_failure BEFORE INSERT ON chat_outbox WHEN NEW.doc_id='failed-relay' BEGIN SELECT RAISE(FAIL,'injected relay checkpoint failure'); END;").unwrap();

        let source = loro::LoroDoc::new();
        source.get_map("large").insert("value", "payload").unwrap();
        source.commit();
        let blob = source.export(loro::ExportMode::all_updates()).unwrap();
        handle.enqueue_checkpoint_obligation(&store, blob);

        assert!(handle.publication_failed.load(Ordering::Acquire));
        assert!(
            lock(&handle.chat2_pending_local)
                .iter()
                .any(|entry| entry.kind == PendingLocalKind::Checkpoint)
        );
        assert!(store.rejected_chat_updates("failed-relay").unwrap().is_empty());

        db.execute_batch("DROP TRIGGER injected_relay_checkpoint_failure;")
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while handle.publication_failed.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        assert!(lock(&handle.chat2_pending_local).is_empty());
        assert_eq!(
            store
                .pending_non_rejected_chat_updates("failed-relay")
                .unwrap()
                .len(),
            ordinary_before
        );
        assert_eq!(
            store.rejected_chat_updates("failed-relay").unwrap().len(),
            1
        );
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_chunk_local_commit_persists_all_chunks_atomically_and_retries_complete_batch() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("atomic-split").unwrap();
        let baseline = store
            .pending_non_rejected_chat_updates("atomic-split")
            .unwrap()
            .len();

        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch(&format!(
            "CREATE TRIGGER fail_second_chunk BEFORE INSERT ON chat_outbox \
             WHEN NEW.doc_id='atomic-split' \
             AND (SELECT COUNT(*) FROM chat_outbox WHERE doc_id='atomic-split') >= {} \
             BEGIN SELECT RAISE(FAIL,'fail second chunk'); END;",
            baseline + 1
        ))
        .unwrap();

        let make_blob = |mut seed: u64| -> String {
            (0..450_000)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    (33 + (seed % 90) as u8) as char
                })
                .collect()
        };
        let first_val = make_blob(0x1111_2222_3333_4444);
        let second_val = make_blob(0x5555_6666_7777_8888);
        let third_val = make_blob(0x9999_aaaa_bbbb_cccc);
        let map = handle.doc.doc().get_map("parts");
        map.insert("a", first_val.as_str()).unwrap();
        map.insert("b", second_val.as_str()).unwrap();
        map.insert("c", third_val.as_str()).unwrap();
        handle.doc.doc().commit();

        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert!(handle.publication_failed.load(Ordering::Acquire));
        assert_eq!(
            store
                .pending_non_rejected_chat_updates("atomic-split")
                .unwrap()
                .len(),
            baseline,
            "failed multi-chunk commit must not leave a partial subset in chat_outbox"
        );
        assert!(
            lock(&handle.chat2_pending_local).len() >= 2,
            "all chunks of the failed commit must be retained for retry"
        );

        db.execute_batch("DROP TRIGGER fail_second_chunk;").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while handle.publication_failed.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        assert!(lock(&handle.chat2_pending_local).is_empty());
        let rows = store
            .pending_non_rejected_chat_updates("atomic-split")
            .unwrap();
        assert!(rows.len() >= baseline + 2);
        let restored = loro::LoroDoc::new();
        for (_, bytes) in rows {
            assert!(bytes.len() <= cielon_sync::chat_client::MAX_PUSH_BYTES);
            restored.import(&bytes).unwrap();
        }
        let restored_map = restored.get_map("parts");
        assert_eq!(
            restored_map
                .get("a")
                .unwrap()
                .into_value()
                .unwrap()
                .into_string()
                .unwrap()
                .as_ref(),
            first_val.as_str()
        );
        assert_eq!(
            restored_map
                .get("b")
                .unwrap()
                .into_value()
                .unwrap()
                .into_string()
                .unwrap()
                .as_ref(),
            second_val.as_str()
        );
        assert_eq!(
            restored_map
                .get("c")
                .unwrap()
                .into_value()
                .unwrap()
                .into_string()
                .unwrap()
                .as_ref(),
            third_val.as_str()
        );
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn publication_failed_stays_set_while_pending_local_is_nonempty_under_frontier_retirement() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("flag-sync").unwrap();

        let cp_doc = loro::LoroDoc::new();
        cp_doc.get_text("t").insert(0, "covered-obligation").unwrap();
        cp_doc.commit();
        let cp_bytes = cp_doc.export(loro::ExportMode::all_updates()).unwrap();
        let cp_vv = cp_doc.oplog_vv();

        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail_flag_sync BEFORE INSERT ON chat_outbox \
             WHEN NEW.doc_id='flag-sync' \
             BEGIN SELECT RAISE(FAIL, 'simulated disk error'); END;",
        )
        .unwrap();

        handle.enqueue_checkpoint_obligation(&store, cp_bytes);
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "failed local behind obligation")
            .unwrap();
        handle.doc.doc().commit();

        assert!(handle.publication_failed.load(Ordering::Acquire));
        assert_eq!(lock(&handle.chat2_pending_local).len(), 2);

        handle.retire_covered_rejections(&store, &cp_vv);
        assert!(
            handle.publication_failed.load(Ordering::Acquire),
            "retiring covered checkpoint must keep publication_failed set while failed local entry remains"
        );
        assert_eq!(lock(&handle.chat2_pending_local).len(), 1);

        db.execute_batch("DROP TRIGGER fail_flag_sync;").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while handle.publication_failed.load(Ordering::Acquire) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("remaining failed local entry should flush once SQLite recovers");
        assert!(lock(&handle.chat2_pending_local).is_empty());
        assert!(!store.pending_non_rejected_chat_updates("flag-sync").unwrap().is_empty());

        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn caller_and_watch_protect_the_open_to_attach_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let host = DocHost::new(
            Arc::new(DocsStore::open(dir.path()).unwrap()),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let held = host.open_local("held").unwrap();
        for i in 0..30 {
            host.open_local(&format!("other-{i}")).unwrap();
        }
        assert!(lock(&host.inner.handles).contains_key("held"));
        let watch = held.watch_messages();
        drop(held);
        for i in 30..60 {
            host.open_local(&format!("other-{i}")).unwrap();
        }
        assert!(lock(&host.inner.handles).contains_key("held"));
        drop(watch);
        host.open_local("overflow").unwrap();
        assert!(!lock(&host.inner.handles).contains_key("held"));
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn opening_many_chats_bounds_active_clients() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        for i in 0..300 {
            host.open(&format!("chat-{i}")).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let running = lock(&host.inner.handles)
            .values()
            .filter(|h| h.sync_started.load(Ordering::Acquire))
            .count();
        assert!(
            running > 0 && running <= ACTIVE_SYNC_CAP,
            "active clients: {running}"
        );
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn local_open_journals_without_starting_sync_and_reuses_the_document() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("local").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "offline update")
            .unwrap();
        handle.doc.doc().commit();
        assert!(!handle.sync_started.load(Ordering::Acquire));
        assert!(lock(&handle.chat2).is_none());
        assert!(!store.pending_chat_updates("local").unwrap().is_empty());
        assert!(lock(&handle.chat2_pending_local).is_empty());
        let same = host.open("local").unwrap();
        assert!(Arc::ptr_eq(&handle, &same));
        assert!(handle.sync_requested.load(Ordering::Acquire));
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn local_updates_during_relay_import_wait_behind_registered_checkpoint_obligation() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open_local("relay-import-defer").unwrap();
        for (id, _) in store.pending_chat_updates("relay-import-defer").unwrap() {
            store.acknowledge_chat_update("relay-import-defer", &id).unwrap();
        }
        assert!(store.pending_chat_updates("relay-import-defer").unwrap().is_empty());

        let guard = handle.begin_relay_import_publish(store.clone());

        let remote = loro::LoroDoc::new();
        remote.set_peer_id(777).unwrap();
        remote.get_text("body").insert(0, "oversized-prerequisite").unwrap();
        remote.commit();
        let remote_bytes = remote.export(loro::ExportMode::all_updates()).unwrap();
        handle.doc.import_with(&remote_bytes, "").unwrap();

        handle
            .doc
            .doc()
            .get_text("body")
            .insert(22, "-dependent-local")
            .unwrap();
        handle.doc.doc().commit();

        assert!(
            store.pending_chat_updates("relay-import-defer").unwrap().is_empty(),
            "dependent local row must wait until relay import registers recovery"
        );

        handle.enqueue_checkpoint_obligation(&store, remote_bytes);
        drop(guard);

        assert!(handle.has_checkpoint_barrier());
        assert!(
            store
                .pending_uploadable_chat_updates("relay-import-defer")
                .unwrap()
                .is_empty(),
            "rejected obligation must precede dependent local row in outbox"
        );
        assert_eq!(
            store.rejected_chat_updates("relay-import-defer").unwrap().len(),
            1
        );
        assert_eq!(
            store
                .pending_non_rejected_chat_updates("relay-import-defer")
                .unwrap()
                .len(),
            1
        );
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn a_chat_without_an_id_is_never_opened() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        assert!(host.open("").is_err());
        assert!(host.open_local("").is_err());
        let steer = SessionCommandPayload::Steer { prompt: "hi".into(), message_id: None };
        assert!(host.queue_command_with_transfers("", steer, Vec::new()).is_err());
        assert!(lock(&host.inner.handles).is_empty());
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn salvage_inspection_does_not_open_healthy_or_unrecoverable_chats() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Mock,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        for n in 0..300 {
            let id = format!("healthy-{n}");
            let doc = SessionDoc::init(&id).unwrap();
            let entry: SessionMessageEntry = serde_json::from_value(serde_json::json!({
                "id": "message", "role": "user", "parts": [], "createdAt": 1, "deviceId": "host"
            }))
            .unwrap();
            doc.push_message(&entry).unwrap();
            store
                .save_snapshot_with_cursor(&id, &doc.export_snapshot().unwrap(), 0, 2)
                .unwrap();
            host.salvage_chat_transcript(&id).await.unwrap();
        }
        host.salvage_chat_transcript("no-recovery-source")
            .await
            .unwrap();
        assert!(lock(&host.inner.handles).is_empty());
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_watched_chat_keeps_its_read_cache() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig { device_id: "here".into(), default_harness: HarnessId::Mock, edge: None },
        );
        let handles: Vec<_> = (0..12).map(|i| host.open(&format!("chat-{i}")).unwrap()).collect();
        for handle in &handles {
            for m in 0..100 {
                handle.write_user_message(&format!("m{m}"), &"words ".repeat(40), m).unwrap();
            }
        }
        let watch = handles[0].watch_messages();
        for handle in &handles {
            assert_eq!(handle.doc().read_entries().unwrap().len(), 100);
            handle.write_user_message("later", "a change", 500).unwrap();
            handle.publish_messages_if_watched();
            assert_eq!(handle.doc().read_entries().unwrap().len(), 101);
        }
        assert_eq!(handles[0].doc().entries_cached(), 101, "the watched chat keeps its entries");
        let watched = handles[0].doc().cached_bytes();
        assert!(watched > 100 * 240, "its entries' bytes are counted: {watched}");
        for handle in &handles[1..] {
            assert_eq!(handle.doc().entries_cached(), 0, "an unwatched chat keeps no entries");
        }
        let floor = handles[1].resident_estimate();
        assert!(handles[0].resident_estimate() >= floor + watched, "the budget counts the watched chat's cache");
        drop(watch);
        handles[0].write_user_message("after", "a change", 600).unwrap();
        handles[0].publish_messages_if_watched();
        assert_eq!(handles[0].doc().entries_cached(), 0);
        drop(handles);
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_evicted_chat_frees_its_doc_and_read_cache() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig { device_id: "here".into(), default_harness: HarnessId::Mock, edge: None },
        );
        let handle = host.open("big").unwrap();
        for i in 0..200 {
            handle.write_user_message(&format!("m{i}"), "words", i).unwrap();
        }
        let watch = handle.watch_messages();
        assert_eq!(handle.doc().read_entries().unwrap().len(), 200);
        assert_eq!(handle.doc().entries_cached(), 200);
        drop(watch);
        handle.write_user_message("unwatched", "words", 999).unwrap();
        handle.publish_messages_if_watched();
        assert_eq!(handle.doc().entries_cached(), 0, "an unwatched chat keeps no second copy");
        let doc = Arc::downgrade(&handle.doc_arc());
        drop(handle);
        for i in 0..WARM_DOC_CAP {
            host.open(&format!("other-{i}")).unwrap();
        }
        host.open("overflow").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                host.evict_over_budget();
                if !lock(&host.inner.handles).contains_key("big") && doc.upgrade().is_none() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the evicted chat's doc (and its read cache) is freed");
        host.shutdown_workers().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn lru_eviction_replays_unacknowledged_updates_after_reopen() {
        let _budget_guard = SYNC_TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "writer".into(),
                default_harness: HarnessId::Codex,
                edge: Some(EdgeConfig::with_static_token("http://127.0.0.1:1", "test")),
            },
        );
        let handle = host.open("evicted").unwrap();
        handle
            .doc
            .doc()
            .get_text("body")
            .insert(0, "unacknowledged cleanup")
            .unwrap();
        handle.doc.doc().commit();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while lock(&handle.chat2).is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(lock(&handle.chat2).as_ref().unwrap().stats().pending_pushes > 0);
        for i in 0..WARM_DOC_CAP {
            host.open(&format!("other-{i}")).unwrap();
        }

        host.stop_sync(&handle).await;
        assert!(
            !host.pinned(&handle),
            "durably queued ops need not retain the whole doc in memory"
        );
        drop(handle);
        host.open("overflow").unwrap();
        host.evict_over_budget();
        assert!(!lock(&host.inner.handles).contains_key("evicted"));
        let before = store.pending_chat_updates("evicted").unwrap();
        let reopened = host.open("evicted").unwrap();
        assert_eq!(
            reopened.doc.doc().get_text("body").to_string(),
            "unacknowledged cleanup"
        );
        assert_eq!(store.pending_chat_updates("evicted").unwrap(), before);
        drop(reopened);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn sidecar_privacy_correction_serializes_monotonically_retries_and_survives_restart() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        #[derive(Default)]
        struct ServerState {
            puts: Vec<(u64, String)>,
            fail_next_revs: std::collections::VecDeque<u64>,
            delay_first_rev: bool,
        }
        let state = Arc::new(Mutex::new(ServerState {
            puts: Vec::new(),
            fail_next_revs: std::collections::VecDeque::from([2, 3]),
            delay_first_rev: true,
        }));
        let rev1_in_flight = Arc::new(tokio::sync::Notify::new());
        let rev1_in_flight_srv = rev1_in_flight.clone();
        let srv_state = state.clone();
        let srv_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let srv_state = srv_state.clone();
                let rev1_in_flight_srv = rev1_in_flight_srv.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end;
                    loop {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = pos + 4;
                            break;
                        }
                    }
                    let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let mut content_len = 0usize;
                    let mut rev = 0u64;
                    for line in header_text.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            } else if k.eq_ignore_ascii_case("x-zeron-blob-rev") {
                                rev = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    while buf.len() < header_end + content_len {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body =
                        String::from_utf8_lossy(&buf[header_end..header_end + content_len])
                            .into_owned();
                    let (delay, fail) = {
                        let mut st = lock(&srv_state);
                        let delay = st.delay_first_rev && rev == 1;
                        if delay {
                            st.delay_first_rev = false;
                        }
                        let fail = st.fail_next_revs.front() == Some(&rev);
                        if fail {
                            st.fail_next_revs.pop_front();
                        }
                        (delay, fail)
                    };
                    if delay {
                        rev1_in_flight_srv.notify_one();
                        tokio::time::sleep(Duration::from_millis(80)).await;
                    }
                    if fail {
                        let _ = stream
                            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    lock(&srv_state).puts.push((rev, body));
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .await;
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let cfg = DocHostConfig {
            device_id: "host".into(),
            default_harness: HarnessId::Codex,
            edge: Some(EdgeConfig::with_static_token(
                format!("http://{addr}"),
                "test-token",
            )),
        };
        let host = DocHost::new(store.clone(), cfg.clone());

        host.upload_tool_sidecar(
            "c1",
            cielon_doc::SidecarPayload {
                part_id: "c1--sub--t1".into(),
                output: Some("initial-withheld".into()),
                diff: None,
            },
        );
        tokio::time::timeout(Duration::from_secs(5), rev1_in_flight.notified())
            .await
            .unwrap();
        host.upload_tool_sidecar_durable(
            "c1",
            cielon_doc::SidecarPayload {
                part_id: "c1--sub--t1".into(),
                output: Some("redacted-v2".into()),
                diff: None,
            },
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if lock(&state).puts.len() >= 2
                    && store.list_pending_sidecar_corrections().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            lock(&state).puts,
            vec![
                (1, "initial-withheld".to_owned()),
                (2, "redacted-v2".to_owned()),
            ],
            "initial PUT must complete before durable correction PUT, never overwriting it"
        );

        host.shutdown_workers().await;
        let rev3 = store
            .next_sidecar_rev(
                "c1/c1--sub--t1",
                "c1",
                "c1--sub--t1",
                "text/plain; charset=utf-8",
                Some(b"redacted-v3-after-restart"),
            )
            .unwrap();
        assert_eq!(rev3, 3);
        let restarted = DocHost::new(store.clone(), cfg);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if lock(&state).puts.len() >= 3
                    && store.list_pending_sidecar_corrections().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            lock(&state).puts.last(),
            Some(&(3, "redacted-v3-after-restart".to_owned()))
        );
        restarted.shutdown_workers().await;
        srv_task.abort();
    }

    #[tokio::test]
    async fn sidecar_privacy_correction_verifies_409_supersession_and_bounds_oversized_uploads() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[derive(Default)]
        struct ServerState {
            attempts: Vec<(String, u64, usize, String)>,
            responses: std::collections::VecDeque<(u16, String)>,
        }

        let state = Arc::new(std::sync::Mutex::new(ServerState {
            attempts: Vec::new(),
            responses: std::collections::VecDeque::from([
                (409, r#"{"error":"concurrent_conflict"}"#.into()),
                (409, r#"{"ok":false,"stale":true,"currentRev":"1"}"#.into()),
                (200, r#"{"ok":true}"#.into()),
                (400, r#"{"error":"bad blob revision"}"#.into()),
            ]),
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_state = state.clone();
        let srv_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let srv_state = srv_state.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end = loop {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_owned();
                    let content_len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let rev = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("x-zeron-blob-rev")
                                .then(|| v.trim().parse::<u64>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body =
                        String::from_utf8_lossy(&buf[header_end..header_end + content_len])
                            .into_owned();
                    let (status, resp_body) = {
                        let mut st = lock(&srv_state);
                        st.attempts.push((path, rev, content_len, body));
                        st.responses
                            .pop_front()
                            .unwrap_or((200, r#"{"ok":true}"#.into()))
                    };
                    let reason = match status {
                        200 => "OK",
                        400 => "Bad Request",
                        409 => "Conflict",
                        _ => "Error",
                    };
                    let raw = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = stream.write_all(raw.as_bytes()).await;
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Codex,
                edge: Some(EdgeConfig::with_static_token(
                    format!("http://{addr}"),
                    "test-token",
                )),
            },
        );

        host.upload_tool_sidecar_durable(
            "c1",
            cielon_doc::SidecarPayload {
                part_id: "p-conflict".into(),
                output: Some("redacted".into()),
                diff: None,
            },
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if lock(&state).attempts.len() >= 2
                    && store.list_pending_sidecar_corrections().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(lock(&state).attempts.len(), 2);
        assert_eq!(lock(&state).attempts[0].1, 1);
        assert_eq!(lock(&state).attempts[1].1, 1);

        let huge = "x".repeat(MAX_TOOL_SIDECAR_BYTES + 128);
        host.upload_tool_sidecar(
            "c1",
            cielon_doc::SidecarPayload {
                part_id: "c1--sub--routine-huge".into(),
                output: Some(huge.clone()),
                diff: None,
            },
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            lock(&state).attempts.len(),
            2,
            "oversized routine upload must be skipped before network/SQLite"
        );

        host.upload_tool_sidecar_durable(
            "c1",
            cielon_doc::SidecarPayload {
                part_id: "c1--sub--durable-huge".into(),
                output: Some(huge),
                diff: None,
            },
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if lock(&state).attempts.len() >= 3
                    && store.list_pending_sidecar_corrections().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let (_, _, tombstone_len, tombstone_body) = lock(&state).attempts[2].clone();
        assert!(tombstone_len <= 1024, "tombstone must be small: {tombstone_len}");
        let parsed: Vec<cielon_doc::SessionMessageEntry> =
            serde_json::from_str(&tombstone_body).expect("subagent tombstone must be valid entries JSON");
        assert_eq!(parsed.len(), 1);

        host.upload_tool_sidecar_durable(
            "c1",
            cielon_doc::SidecarPayload {
                part_id: "p-terminal".into(),
                output: Some("bad".into()),
                diff: None,
            },
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if lock(&state).attempts.len() >= 4
                    && store.list_pending_sidecar_corrections().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            lock(&state).attempts.len(),
            4,
            "terminal 400 must NOT retry after clearing outbox"
        );

        host.shutdown_workers().await;
        srv_task.abort();
    }

    #[tokio::test]
    async fn sidecar_privacy_correction_upgrades_prior_v13_store_and_delivers_reconciled_body() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        {
            let _seed = DocsStore::open(dir.path()).unwrap();
        }
        {
            let conn = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
            conn.execute_batch(
                "DROP TABLE sidecar_blobs;
                 CREATE TABLE sidecar_blobs (
                     blob_key     TEXT PRIMARY KEY,
                     chat_id      TEXT NOT NULL,
                     part_id      TEXT NOT NULL,
                     content_type TEXT NOT NULL,
                     rev          INTEGER NOT NULL,
                     pending_body BLOB
                 ) STRICT;
                 DELETE FROM schema_migrations WHERE version > 13;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sidecar_blobs (blob_key, chat_id, part_id, content_type, rev, pending_body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    "c1/c1--sub--legacy",
                    "c1",
                    "c1--sub--legacy",
                    "text/plain; charset=utf-8",
                    3i64,
                    &b"legacy-v13-redacted"[..],
                ],
            )
            .unwrap();
        }

        let puts = Arc::new(std::sync::Mutex::new(Vec::<(u64, String)>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_puts = puts.clone();
        let srv_task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let srv_puts = srv_puts.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let header_end = loop {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let content_len = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let rev = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("x-zeron-blob-rev")
                                .then(|| v.trim().parse::<u64>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let n = stream.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let body =
                        String::from_utf8_lossy(&buf[header_end..header_end + content_len])
                            .into_owned();
                    lock(&srv_puts).push((rev, body));
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .await;
                });
            }
        });

        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: HarnessId::Codex,
                edge: Some(EdgeConfig::with_static_token(
                    format!("http://{addr}"),
                    "test-token",
                )),
            },
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !lock(&puts).is_empty()
                    && store.list_pending_sidecar_corrections().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            *lock(&puts),
            vec![(4, "legacy-v13-redacted".to_owned())],
            "upgraded legacy pending body must deliver at fresh authoritative rev 4"
        );

        host.upload_tool_sidecar_durable(
            "c1",
            cielon_doc::SidecarPayload {
                part_id: "c1--sub--legacy".into(),
                output: Some("fresh-v5-after-upgrade".into()),
                diff: None,
            },
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if lock(&puts).len() >= 2
                    && store.list_pending_sidecar_corrections().unwrap().is_empty()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            *lock(&puts),
            vec![
                (4, "legacy-v13-redacted".to_owned()),
                (5, "fresh-v5-after-upgrade".to_owned()),
            ]
        );

        host.shutdown_workers().await;
        srv_task.abort();
    }
}

#[cfg(test)]
#[path = "doc_host_sync_tests.rs"]
mod sync_lifecycle_tests;

#[path = "doc_host_delivery.rs"]
mod remote_delivery;

#[path = "doc_host_attachments.rs"]
mod attachment_store;

#[cfg(test)]
mod m3_co_driving_tests {
    use super::*;
    use std::time::Duration;
    use async_trait::async_trait;
    use futures::stream::BoxStream;
    use crate::HarnessRegistry;
    use cielon_harness::{Harness, HarnessError, RunControls};
    use cielon_proto::{
        AccessMode, AgentEvent, DoneStatus, HarnessId, Model, OrgShareRole, ReasoningLevel,
        RunRequest, SessionHostKind, ShareMember, ShareRole, ShareSummary, SteeringMode,
    };

    struct PromptCaptureHarness {
        harness: HarnessId,
        prompts: Arc<std::sync::Mutex<Vec<String>>>,
        notify: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl Harness for PromptCaptureHarness {
        fn id(&self) -> HarnessId {
            self.harness
        }
        fn display_name(&self) -> &str {
            "Mock"
        }
        fn supports_steering(&self) -> bool {
            true
        }
        fn steering_mode(&self) -> SteeringMode {
            SteeringMode::StepBoundary
        }
        fn reasoning_levels(&self) -> &[ReasoningLevel] {
            &[ReasoningLevel::Medium]
        }
        async fn models(&self) -> Result<Vec<Model>, HarnessError> {
            Ok(vec![Model {
                default: true,
                id: "mock-1".into(),
                label: "Mock 1".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Medium],
                options: vec![],
            }])
        }
        fn access_modes(&self) -> &[AccessMode] {
            &[AccessMode::FullAccess]
        }
        async fn run(
            &self,
            request: RunRequest,
            _controls: RunControls,
        ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
            self.prompts
                .lock()
                .unwrap()
                .push(request.prompt.clone());
            self.notify.notify_waiters();
            Ok(Box::pin(futures::stream::iter(vec![
                Ok(AgentEvent::TextDelta { text: "ok".into() }),
                Ok(AgentEvent::Done {
                    status: DoneStatus::Completed,
                    result: None,
                    error: None,
                    session_id: None,
                }),
            ])))
        }
    }

    async fn spawn_author_edge_stub(
        authors: HashMap<String, serde_json::Value>,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let authors = Arc::new(authors);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let authors = authors.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 2048];
                    let header_end = loop {
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let header = String::from_utf8_lossy(&raw[..header_end]);
                    let req_line = header.lines().next().unwrap_or("");
                    let path = req_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .split('?')
                        .next()
                        .unwrap_or("/");
                    let (status, body) = if let Some(rest) = path.strip_prefix("/chat2/")
                        && let Some((_, cmd_id)) = rest.split_once("/command-authors/")
                        && let Some(val) = authors.get(cmd_id)
                    {
                        ("200 OK", val.to_string())
                    } else {
                        ("404 Not Found", serde_json::json!({ "error": "not found" }).to_string())
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        (addr, task)
    }

    fn shared_summary(device_id: &str, owner_only_approvals: bool, members: Vec<ShareMember>) -> ShareSummary {
        ShareSummary {
            chat_id: "c-shared".into(),
            root_chat_id: "c-shared".into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: device_id.into(),
            host_kind: SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Co-Drive".into(),
            org_role: OrgShareRole::Viewer,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: ShareRole::Owner,
            members,
            supports_control_grants: true,
            owner_driven_reason: None,
        }
    }

    fn dummy_run_req(cwd: &str, prompt: &str) -> RunRequest {
        RunRequest {
            prompt: prompt.into(),
            harness: Some(HarnessId::Mock),
            model: Some("mock-1".into()),
            reasoning: None,
            model_options: Default::default(),
            cwd: cwd.into(),
            sandbox: cielon_proto::SandboxLevel::DangerFullAccess,
            auto_approve: true,
            access: AccessMode::FullAccess,
            plan: false,
            code_mode: false,
            zeron_mcp_only: false,
            attachments: Vec::new(),
            worktree: None,
            resume: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
            mcp: None,
        }
    }

    #[tokio::test]
    async fn cloud_peer_queue_command_keeps_the_authenticated_driver_after_rpc_returns() {
        use cielon_rpc::{Caller, RpcReply, RpcService, methods, with_caller};
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("device-id"), "cloud-peer-test").unwrap();
        let registry = Arc::new(HarnessRegistry::new());
        let prompts = Arc::new(Mutex::new(Vec::new()));
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Codex,
            prompts: prompts.clone(),
            notify: Default::default(),
        }));
        let core =
            crate::EngineCore::assemble(root.path(), registry, HarnessId::Codex, None).unwrap();
        let rpc = core.rpc_service();
        let chat = "c-shared";
        let cwd = root.path().to_string_lossy().to_string();
        core.workspace
            .create_chat(chat, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let mut share = shared_summary(
            &core.device_id,
            true,
            vec![ShareMember {
                user_id: "alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 1,
            }],
        );
        share.host_kind = SessionHostKind::PersonalCloud;
        let caller = Caller::Peer {
            device: Some("alice-phone".into()),
            grant: Some(cielon_proto::SharedPeerGrant {
                chat_id: chat.into(),
                root_chat_id: chat.into(),
                org_id: share.org_id.clone(),
                host_kind: share.host_kind,
                user_id: "alice".into(),
                role: ShareRole::Driver,
                owner_only_approvals: true,
                ..Default::default()
            }),
        };
        core.org_sync.seed_shares_for_test(vec![share.clone()]);
        let handle = core.doc_host.open(chat).unwrap();
        let run = |id: &str| json!({
            "chatId":chat, "authorUserId":"u-owner", "issuedBy":core.device_id,
            "command":{"kind":"run","messageId":id,"request":{
                "prompt":"peer prompt","cwd":"/untrusted","harness":"cursor",
                "resume":"foreign-session","access":"full-access","sandbox":"danger-full-access",
                "autoApprove":true,"attachments":["/etc/passwd"]
            }}
        });
        core.doc_host.set_provider_auth_test_override(None, None, Default::default());
        for (method, params) in [
            (methods::QUEUE_COMMAND, run("blocked")),
            (
                methods::QUEUE_MESSAGE,
                json!({"chatId":chat, "text":"blocked"}),
            ),
        ] {
            let err = with_caller(caller.clone(), rpc.handle(method, params))
                .await
                .err()
                .unwrap();
            assert!(err.to_string().contains("provider_tos_owner_only"), "{err}");
            assert!(err.to_string().contains("codex_consumer_oauth"), "{err}");
        }
        let approval = json!({"chatId":chat,"command":{
            "kind":"respondInput","requestId":"approve","answers":[]
        }});
        assert!(
            with_caller(caller.clone(), rpc.handle(methods::QUEUE_COMMAND, approval))
                .await
                .is_err()
        );
        assert!(
            with_caller(
                caller.clone(),
                rpc.handle(methods::RETRY_DELIVERY, json!({"chatId":chat}))
            )
            .await
            .is_err()
        );
        assert!(handle.doc.read_commands().unwrap().is_empty());

        let allow_key = || core.doc_host.set_provider_auth_test_override(
            None, None, std::collections::BTreeMap::from([("OPENAI_API_KEY".into(), "sk-test".into())])
        );
        allow_key();
        let queue_lock = handle.drain_lock.lock().await;
        let owner_row = core.doc_host.queue_message(chat, "owner", vec![]).unwrap();
        let edit = json!({"chatId":chat, "id":owner_row, "text":"spoofed"});
        assert!(
            with_caller(
                caller.clone(),
                rpc.handle(methods::UPDATE_QUEUED_MESSAGE, edit)
            )
            .await
            .is_err()
        );
        assert_eq!(
            handle.doc.take_queued(&owner_row).unwrap().unwrap().text,
            "owner"
        );
        let RpcReply::Value(row) = with_caller(
            caller.clone(),
            rpc.handle(
                methods::QUEUE_MESSAGE,
                json!({"chatId":chat, "messageId":owner_row, "text":"queued peer",
                "config":{"harness":"cursor"}, "attachments":["/etc/passwd"]}),
            ),
        )
        .await
        .unwrap() else {
            panic!("missing queue row id")
        };
        let row_id = row["id"].as_str().unwrap();
        assert_ne!(row_id, owner_row);
        let queued = handle.doc.take_queued(row_id).unwrap().unwrap();
        assert_eq!(queued.issued_by, "alice-phone");
        assert!(queued.config.is_none());
        assert_eq!(
            handle.doc.queued_meta(row_id),
            Some((Some("alice".into()), Some(row_id.into())))
        );
        core.doc_host
            .set_provider_auth_test_override(None, None, Default::default());
        let denied = core
            .doc_host
            .dispatch_queued(&handle, &queued, QueueSend::NextTurn)
            .await
            .unwrap_err();
        assert!(
            denied.to_string().contains("codex_consumer_oauth"),
            "{denied}"
        );
        assert!(!core.doc_host.peer_grant_path(chat, row_id).exists());
        // Spoofing the owner's author in the document cannot reauthorize a replay.
        handle
            .doc
            .set_queued_meta(row_id, Some("u-owner"), Some(row_id))
            .unwrap();
        assert!(
            core.doc_host
                .dispatch_queued(&handle, &queued, QueueSend::NextTurn)
                .await
                .is_err()
        );
        drop(queue_lock);

        allow_key();
        let drain = handle.command_drain_lock.lock().await;
        let RpcReply::Value(value) = with_caller(
            caller.clone(),
            rpc.handle(methods::QUEUE_COMMAND, run("attempt")),
        )
        .await
        .unwrap() else {
            panic!("missing command id")
        };
        let id = value["commandId"].as_str().unwrap();
        let pending = handle
            .doc
            .read_commands()
            .unwrap()
            .into_iter()
            .find(|c| c.id == id)
            .unwrap();
        assert_eq!(pending.issued_by, "alice-phone");
        assert_eq!(pending.author_user_id.as_deref(), Some("alice"));
        assert!(core.doc_host.peer_grant_path(chat, id).exists());
        // The task-local caller is now Local. Revoke the key before draining.
        core.doc_host
            .set_provider_auth_test_override(None, None, Default::default());
        drop(drain);
        core.doc_host.drain_commands(&handle).await;
        let rejected = handle
            .doc
            .read_commands()
            .unwrap()
            .into_iter()
            .find(|c| c.id == id)
            .unwrap();
        assert_eq!(rejected.status, SessionCommandStatus::Rejected);
        assert_eq!(
            rejected.resolution.as_deref(),
            Some(CODEX_SHARED_DRIVER_TOS_REJECTION)
        );
        assert!(!core.doc_host.peer_grant_path(chat, id).exists());
        core.doc_host.retry_delivery(chat).unwrap();
        assert_eq!(handle.doc.read_commands().unwrap().len(), 1);
        assert!(prompts.lock().unwrap().is_empty());

        allow_key();
        with_caller(
            caller.clone(),
            rpc.handle(methods::QUEUE_COMMAND, run("accepted")),
        )
        .await
        .unwrap();
        core.doc_host.drain_commands(&handle).await;
        let request = core.sessions.last_request(chat).unwrap();
        assert_eq!(request.cwd, cwd);
        assert_ne!(request.harness, Some(HarnessId::Cursor));
        assert!(!request.auto_approve);
        assert_eq!(request.sandbox, cielon_proto::SandboxLevel::WorkspaceWrite);
        assert_ne!(request.resume.as_deref(), Some("foreign-session"));
        assert!(request.attachments.is_empty());
        assert_eq!(
            core.doc_host.last_turn_author(chat).as_deref(),
            Some("alice")
        );
        assert!(
            handle
                .doc
                .read_entries()
                .unwrap()
                .iter()
                .any(|m| m.id == "accepted" && m.author_user_id.as_deref() == Some("alice"))
        );

        // A temporary Driver who no longer has an active grant cannot spend
        // another turn via the device channel, even with an old driver token.
        share.members[0].role = ShareRole::Viewer;
        core.org_sync.seed_shares_for_test(vec![share]);
        with_caller(caller, rpc.handle(methods::QUEUE_COMMAND, run("expired")))
            .await
            .unwrap();
        core.doc_host.drain_commands(&handle).await;
        assert_eq!(
            handle.doc.read_commands().unwrap().last().unwrap().status,
            SessionCommandStatus::Rejected
        );
        core.shutdown().await;
    }

    #[tokio::test]
    async fn unknown_harnesses_and_claude_pins_cannot_borrow_host_keys() {
        let root = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble(
            root.path(),
            Arc::new(HarnessRegistry::new()),
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let host = &core.doc_host;
        host.set_provider_auth_test_override(
            None,
            None,
            std::collections::BTreeMap::from([
                ("ANTHROPIC_API_KEY".into(), "test-key".into()),
                ("OPENAI_API_KEY".into(), "test-key".into()),
                ("GEMINI_API_KEY".into(), "test-key".into()),
            ]),
        );
        for harness in HarnessId::ALL
            .into_iter()
            .chain([HarnessId::from_slug("acp.example").unwrap()])
        {
            let known = matches!(
                harness,
                HarnessId::Codex | HarnessId::ClaudeCode | HarnessId::Antigravity
            );
            for kind in [
                SessionHostKind::Local,
                SessionHostKind::PersonalCloud,
                SessionHostKind::OrgCloud,
            ] {
                assert_eq!(
                    host.owner_driven_reason_for_chat("chat", kind, harness)
                        .await,
                    (!known && kind != SessionHostKind::OrgCloud)
                        .then_some("unverified_provider_auth"),
                    "{kind:?} {harness:?}"
                );
            }
            let rejection = provider_shared_driver_tos_rejection(harness);
            assert!(rejection.contains("provider_tos_owner_only"));
            assert!(rejection.contains(provider_owner_driven_reason(harness)));
        }
        core.agent_accounts
            .set_pin(HarnessId::ClaudeCode, "chat", Some("personal"));
        assert_eq!(
            host.owner_driven_reason_for_chat(
                "chat",
                SessionHostKind::Local,
                HarnessId::ClaudeCode
            )
            .await,
            Some("claude_consumer_oauth"),
            "recovery before RPC setup"
        );
        let _rpc = core.rpc_service();
        for kind in [SessionHostKind::Local, SessionHostKind::PersonalCloud] {
            assert_eq!(
                host.owner_driven_reason_for_chat("chat", kind, HarnessId::ClaudeCode)
                    .await,
                Some("claude_consumer_oauth")
            );
            assert_eq!(
                host.owner_driven_reason_for_chat("other", kind, HarnessId::ClaudeCode)
                    .await,
                None
            );
        }
        assert_eq!(
            host.owner_driven_reason_for_chat(
                "chat",
                SessionHostKind::OrgCloud,
                HarnessId::ClaudeCode
            )
            .await,
            None
        );
        // A run.preparing hook may select OAuth after the early check.
        core.agent_accounts
            .set_pin_hook(Arc::new(|_, _| Box::pin(async { Some("late-pin".into()) })));
        let mut request = dummy_run_req(".", "late pin");
        request.env.insert(SHARED_DRIVER_ENV.into(), "1".into());
        let error = core
            .sessions
            .registry()
            .prepare_run(HarnessId::ClaudeCode, Some("other"), &mut request)
            .await
            .unwrap_err();
        assert_eq!(error, CLAUDE_SHARED_DRIVER_TOS_REJECTION);
        assert!(!request.env.contains_key("CLAUDE_CODE_OAUTH_TOKEN"));
        assert!(!request.env.contains_key(SHARED_DRIVER_ENV));
        core.shutdown().await;
    }

    #[tokio::test]
    async fn host_verifies_command_authors_enforces_owner_only_approvals_and_formats_speaker() {
        check_driver_commands(true).await;
    }

    #[tokio::test]
    async fn local_host_accepts_verified_driver_messages_but_keeps_approvals_private() {
        check_driver_commands(false).await;
    }

    async fn check_driver_commands(cloud: bool) {
        let mut authors = HashMap::new();
        authors.insert(
            "cmd-viewer".into(),
            serde_json::json!({
                "commandId": "cmd-viewer",
                "authorUserId": "u-bob",
                "role": "viewer",
                "createdAt": 100
            }),
        );
        authors.insert(
            "cmd-driver-input".into(),
            serde_json::json!({
                "commandId": "cmd-driver-input",
                "authorUserId": "u-alice",
                "role": "driver",
                "createdAt": 100
            }),
        );
        authors.insert(
            "cmd-owner-input".into(),
            serde_json::json!({
                "commandId": "cmd-owner-input",
                "authorUserId": "u-owner",
                "role": "owner",
                "createdAt": 100
            }),
        );
        authors.insert(
            "cmd-alice-run".into(),
            serde_json::json!({
                "commandId": "cmd-alice-run",
                "authorUserId": "u-alice",
                "role": "driver",
                "createdAt": 100
            }),
        );
        let (addr, server) = spawn_author_edge_stub(authors).await;

        let root = tempfile::tempdir().unwrap();
        if cloud {
            std::fs::write(root.path().join("device-id"), "org-cloud-test").unwrap();
        }
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Codex,
            prompts: prompts.clone(),
            notify: notify.clone(),
        }));
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Codex,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();
        core.doc_host.set_provider_auth_test_override(
            None,
            None,
            std::collections::BTreeMap::from([("OPENAI_API_KEY".into(), "test-key".into())]),
        );
        core.workspace
            .create_chat(
                "c-shared",
                None,
                Some(&core.device_id),
                None,
                Some(root.path().to_string_lossy().into_owned()),
            )
            .unwrap();
        core.org_sync.register_member_name("u-alice", "Alice");
        core.org_sync.register_member_name("u-owner", "Owner");
        let members = vec![
            ShareMember {
                user_id: "u-owner".into(),
                role: ShareRole::Owner,
                invited_by: "u-owner".into(),
                created_at: 1,
            },
            ShareMember {
                user_id: "u-alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 2,
            },
            ShareMember {
                user_id: "u-bob".into(),
                role: ShareRole::Viewer,
                invited_by: "u-owner".into(),
                created_at: 3,
            },
        ];
        let mut share = shared_summary(&core.device_id, true, members);
        if cloud {
            share.host_kind = SessionHostKind::OrgCloud;
        }
        core.org_sync.seed_shares_for_test(vec![share]);

        let handle = core.doc_host.open("c-shared").unwrap();

        // 1. Forged author_user_id in Loro with no Edge record must be rejected (never trusted!).
        let spoof_cmd = SessionCommandEntry {
            id: "cmd-spoof".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(root.path().to_str().unwrap(), "pwned"),
                message_id: "msg-spoof".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 100,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-owner".into()),
            verified_by_edge: Some(true),
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &spoof_cmd)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert!(prompts.lock().unwrap().is_empty());

        // 2. Viewer-authored remote command is rejected.
        let viewer_cmd = SessionCommandEntry {
            id: "cmd-viewer".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(root.path().to_str().unwrap(), "viewer prompt"),
                message_id: "msg-viewer".into(),
            },
            issued_by: "remote-viewer-dev".into(),
            issued_at: 101,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-owner".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &viewer_cmd)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert!(prompts.lock().unwrap().is_empty());

        let denial = "Only the session owner can answer approval prompts";
        let driver_input = SessionCommandEntry {
            id: "cmd-driver-input".into(),
            payload: SessionCommandPayload::RespondInput {
                request_id: "req-1".into(),
                answers: Vec::new(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 102,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-owner".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_input)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(denial));

        let owner_input = SessionCommandEntry {
            id: "cmd-owner-input".into(),
            payload: SessionCommandPayload::RespondInput {
                request_id: "req-missing".into(),
                answers: Vec::new(),
            },
            issued_by: "remote-owner-dev".into(),
            issued_at: 103,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let owner_res = core
            .doc_host
            .execute(&core.sessions, &handle, &owner_input)
            .await;
        // Not rejected by owner_only_approvals; fails/rejects only because req-missing isn't live.
        assert!(!matches!(
            &owner_res,
            Ok((SessionCommandStatus::Rejected, Some(msg)))
                if msg == denial
        ));

        // A confirmed Driver may send a prompt on either kind of host.
        let alice_run = SessionCommandEntry {
            id: "cmd-alice-run".into(),
            payload: SessionCommandPayload::Run {
                request: {
                    let mut request = dummy_run_req("/untrusted", "Fix login test");
                    request.resume = Some("untrusted-session".into());
                    request.worktree = Some(cielon_proto::WorktreeSpec {
                        repo_path: "/untrusted".into(),
                        base: "untrusted".into(),
                        space_id: None,
                    });
                    request.env.insert("SPOOF".into(), "1".into());
                    request.attachments.push("/private/host-file".into());
                    request.system_instructions = Some("attacker".into());
                    request
                },
                message_id: "msg-alice-1".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 104,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-spoofed".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &alice_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("harness should receive verified driver prompt");
        assert_eq!(
            prompts.lock().unwrap().as_slice(),
            &["[From Alice]: Fix login test".to_string()]
        );

        let request = core.sessions.last_request("c-shared").unwrap();
        assert_ne!(request.cwd, "/untrusted");
        assert!(!request.auto_approve);
        assert_ne!(request.harness, Some(HarnessId::Mock));
        assert_ne!(request.resume.as_deref(), Some("untrusted-session"));
        assert_eq!(request.sandbox, cielon_proto::SandboxLevel::WorkspaceWrite);
        assert!(request.worktree.is_none());
        assert!(request.system_instructions.is_none());
        assert!(request.attachments.is_empty());
        assert!(request.extra_mcp.is_empty());
        assert!(!request.env.contains_key("SPOOF"));
        let entries = handle.doc().read_entries().unwrap();
        let canonical = entries
            .iter()
            .find(|e| e.id == "msg-alice-1")
            .expect("canonical user message persisted");
        assert_eq!(canonical.author_user_id.as_deref(), Some("u-alice"));
        assert_eq!(canonical.author_name.as_deref(), Some("Alice"));
        assert_eq!(
            canonical.parts,
            vec![cielon_doc::MessagePart::Text {
                id: "t0".into(),
                text: "Fix login test".into(),
            }]
        );

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn share_change_and_removal_reconciles_read_only_cache_and_redials_chat2() {
        use futures::{SinkExt, StreamExt};
        use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_hdr_async;
        use tokio_tungstenite::tungstenite::Message as WsMessage;
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
        use tokio_tungstenite::tungstenite::http::StatusCode;
        use cielon_sync::chat_frames::{self as wire, frame_type};

        // 0 = viewer, 1 = driver, 2 = forbidden (403)
        let acl_mode = Arc::new(AtomicU8::new(0));
        let acl_mode_srv = acl_mode.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_conn_count = Arc::new(AtomicUsize::new(0));
        let ws_conn_srv = ws_conn_count.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let ws_conn_srv = ws_conn_srv.clone();
                let acl_mode_srv = acl_mode_srv.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 1024];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]);
                    if !head.contains("Upgrade: websocket") && !head.contains("upgrade: websocket") {
                        // HTTP fallback /rows or /comments -> 500
                        use tokio::io::{AsyncReadExt, AsyncWriteExt};
                        let mut s = stream;
                        let mut buf = [0u8; 512];
                        let _ = s.read(&mut buf).await;
                        let _ = s
                            .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    ws_conn_srv.fetch_add(1, Ordering::SeqCst);
                    let mode = acl_mode_srv.load(Ordering::SeqCst);
                    if mode == 2 {
                        let _ = accept_hdr_async(stream, |_req: &Request, _resp: Response| {
                            Err(Response::builder()
                                .status(StatusCode::FORBIDDEN)
                                .body(Some("revoked".into()))
                                .unwrap())
                        })
                        .await;
                        return;
                    }
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let _hello = ws.next().await;
                    let role = if mode == 1 { "driver" } else { "viewer" };
                    ws.send(WsMessage::Binary(wire::encode(
                        frame_type::STATE,
                        &serde_json::json!({
                            "headSeq": 0,
                            "seqFloor": 0,
                            "checkpointSeq": 0,
                            "checkpointSize": 0,
                            "role": role,
                            "frozen": false
                        }),
                        &[],
                    )))
                    .await
                    .unwrap();
                    while let Some(Ok(msg)) = ws.next().await {
                        let WsMessage::Binary(bytes) = msg else {
                            continue;
                        };
                        let Some(frame) = wire::decode(&bytes) else {
                            continue;
                        };
                        match frame.kind {
                            frame_type::ROWS_REQ => {
                                let _ = ws
                                    .send(WsMessage::Binary(wire::encode(
                                        frame_type::ROWS_DONE,
                                        &serde_json::json!({ "headSeq": 0 }),
                                        &[],
                                    )))
                                    .await;
                            }
                            frame_type::PROBE => {
                                let _ = ws
                                    .send(WsMessage::Binary(wire::encode(
                                        frame_type::PROBE_OK,
                                        &serde_json::json!({ "headSeq": 0 }),
                                        &[],
                                    )))
                                    .await;
                            }
                            _ => {}
                        }
                    }
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(HarnessRegistry::new());
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("local-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-peer",
        )
        .unwrap();

        let make_share = |role: ShareRole| ShareSummary {
            chat_id: "c-reconcile".into(),
            root_chat_id: "c-reconcile".into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: "remote-host".into(),
            host_kind: SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Reconcile".into(),
            org_role: OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role,
            members: Vec::new(),
            supports_control_grants: true,
            owner_driven_reason: None,
        };

        // 1. Seed Viewer -> open -> connects as Ready + read-only
        core.org_sync
            .seed_shares_for_test(vec![make_share(ShareRole::Viewer)]);
        let handle = core.doc_host.open("c-reconcile").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if handle.chat2_connection_state().0 == cielon_proto::SubscriptionState::Ready
                    && ws_conn_count.load(Ordering::SeqCst) >= 1
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("initial Viewer chat2 Ready");
        assert!(core.doc_host.is_read_only("c-reconcile"));

        // 2. Promote Viewer -> Driver -> clears read-only & redials to get driver STATE
        let conns_before_promote = ws_conn_count.load(Ordering::SeqCst);
        acl_mode.store(1, Ordering::SeqCst);
        core.org_sync
            .seed_shares_for_test(vec![make_share(ShareRole::Driver)]);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if ws_conn_count.load(Ordering::SeqCst) > conns_before_promote
                    && handle.chat2_connection_state().0 == cielon_proto::SubscriptionState::Ready
                    && !core.doc_host.is_read_only("c-reconcile")
                    && !lock(&handle.chat2)
                        .as_ref()
                        .is_some_and(cielon_sync::ChatClient::is_read_only)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "Driver promotion redials and clears server_read_only: ws_conn={} state={:?} doc_ro={} client_ro={:?}",
                ws_conn_count.load(Ordering::SeqCst),
                handle.chat2_connection_state(),
                core.doc_host.is_read_only("c-reconcile"),
                lock(&handle.chat2).as_ref().map(cielon_sync::ChatClient::is_read_only),
            )
        });

        // 3. Demote Driver -> Viewer -> sets read-only & redials to get viewer STATE
        let conns_before_demote = ws_conn_count.load(Ordering::SeqCst);
        acl_mode.store(0, Ordering::SeqCst);
        core.org_sync
            .seed_shares_for_test(vec![make_share(ShareRole::Viewer)]);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if ws_conn_count.load(Ordering::SeqCst) > conns_before_demote
                    && handle.chat2_connection_state().0 == cielon_proto::SubscriptionState::Ready
                    && core.doc_host.is_read_only("c-reconcile")
                    && lock(&handle.chat2)
                        .as_ref()
                        .is_some_and(cielon_sync::ChatClient::is_read_only)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("Viewer demotion redials and engages read-only");

        // 4. Remove share completely -> clears cached read-only + redials -> 403 -> Failed!
        let conns_before_remove = ws_conn_count.load(Ordering::SeqCst);
        acl_mode.store(2, Ordering::SeqCst);
        core.org_sync.seed_shares_for_test(Vec::new());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if ws_conn_count.load(Ordering::SeqCst) > conns_before_remove
                    && handle.chat2_connection_state().0 == cielon_proto::SubscriptionState::Failed
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("Share removal clears cache and redials against Edge ACL -> Failed");
        assert!(!core.doc_host.is_read_only("c-reconcile"));

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn post_message_writes_human_only_without_running_agent_and_injects_context_on_next_turn() {
        let mut authors = HashMap::new();
        authors.insert(
            "cmd-alice-human".into(),
            serde_json::json!({
                "commandId": "cmd-alice-human",
                "authorUserId": "u-alice",
                "role": "driver",
                "createdAt": 100
            }),
        );
        authors.insert(
            "cmd-owner-human".into(),
            serde_json::json!({
                "commandId": "cmd-owner-human",
                "authorUserId": "u-owner",
                "role": "owner",
                "createdAt": 101
            }),
        );
        authors.insert(
            "cmd-alice-run".into(),
            serde_json::json!({
                "commandId": "cmd-alice-run",
                "authorUserId": "u-alice",
                "role": "driver",
                "createdAt": 102
            }),
        );
        let (addr, server) = spawn_author_edge_stub(authors).await;

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Codex,
            prompts: prompts.clone(),
            notify: notify.clone(),
        }));
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Codex,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();
        core.doc_host.set_provider_auth_test_override(
            None,
            None,
            std::collections::BTreeMap::from([("OPENAI_API_KEY".into(), "test-key".into())]),
        );
        core.workspace
            .create_chat(
                "c-shared",
                None,
                Some(&core.device_id),
                None,
                Some(root.path().to_string_lossy().into_owned()),
            )
            .unwrap();
        core.org_sync.register_member_name("u-alice", "Alice");
        core.org_sync.register_member_name("u-owner", "Owner");
        let members = vec![
            ShareMember {
                user_id: "u-owner".into(),
                role: ShareRole::Owner,
                invited_by: "u-owner".into(),
                created_at: 1,
            },
            ShareMember {
                user_id: "u-alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 2,
            },
        ];
        let share = shared_summary(&core.device_id, true, members);
        core.org_sync.seed_shares_for_test(vec![share]);

        let handle = core.doc_host.open("c-shared").unwrap();

        let post1 = SessionCommandEntry {
            id: "cmd-alice-human".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "@owner check this race".into(),
                message_id: "msg-h1".into(),
                mentions: vec!["u-owner".into()],
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 200,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st1, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &post1)
            .await
            .unwrap();
        assert_eq!(st1, SessionCommandStatus::Applied);
        assert!(prompts.lock().unwrap().is_empty());
        assert!(!core.sessions.turn_in_flight("c-shared"));

        let post2 = SessionCommandEntry {
            id: "cmd-owner-human".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "@alice looks fixable".into(),
                message_id: "msg-h2".into(),
                mentions: vec!["u-alice".into()],
            },
            issued_by: core.device_id.clone(),
            issued_at: 205,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .record_local_owner_command(&post2.id, now_ms())
            .unwrap();
        let (st2, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &post2)
            .await
            .unwrap();
        assert_eq!(st2, SessionCommandStatus::Applied);
        assert!(prompts.lock().unwrap().is_empty());
        let chat_after_post = core.workspace.chat("c-shared").unwrap().unwrap();
        assert!(chat_after_post.last_message_at.is_some());
        assert_eq!(
            chat_after_post.last_message_preview.as_deref(),
            Some("@alice looks fixable")
        );

        let entries_before = handle.doc().read_entries().unwrap();
        assert_eq!(entries_before.len(), 2);
        assert!(entries_before[0].human_only);
        assert!(entries_before[1].human_only);
        assert_eq!(entries_before[0].author_name.as_deref(), Some("Alice"));
        assert_eq!(entries_before[1].author_name.as_deref(), Some("Owner"));

        // Slash commands skip team discussion context injection.
        let pending_ctx = DocHost::collect_pending_human_context(&handle);
        assert!(pending_ctx.is_some());
        assert_eq!(
            DocHost::prepend_human_context("/compact", pending_ctx.as_deref()),
            "/compact"
        );

        let alice_run = SessionCommandEntry {
            id: "cmd-alice-run".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(root.path().to_str().unwrap(), "now fix it"),
                message_id: "msg-run-1".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 210,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_run, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &alice_run)
            .await
            .unwrap();
        assert_eq!(st_run, SessionCommandStatus::Applied);

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("harness should receive agent prompt with team context");

        assert_eq!(
            prompts.lock().unwrap().as_slice(),
            &[
                "[Team discussion since your last reply — for context only]\nAlice: @owner check this race\nOwner: @alice looks fixable\n[End of team discussion]\n\n[From Alice]: now fix it".to_string()
            ]
        );

        let canonical_run = handle
            .doc()
            .read_entries()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "msg-run-1")
            .expect("canonical run entry persisted");
        assert!(!canonical_run.human_only);
        assert_eq!(
            canonical_run.parts,
            vec![cielon_doc::MessagePart::Text {
                id: "t0".into(),
                text: "now fix it".into(),
            }]
        );
        assert_eq!(DocHost::collect_pending_human_context(&handle), None);

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn queued_proposal_apply_verifies_live_proposal_state_at_dispatch_and_gates_stale_items() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let payload_state: Arc<std::sync::Mutex<Result<serde_json::Value, u16>>> =
            Arc::new(std::sync::Mutex::new(Ok(serde_json::json!({
                "proposals": [],
                "headSeq": 0,
                "currentRoomHeadSeq": 10
            }))));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_state = payload_state.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let state = srv_state.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf).await;
                    let resp = match state.lock().unwrap().clone() {
                        Ok(val) => {
                            let body = val.to_string();
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            )
                        }
                        Err(code) => {
                            let body = format!("{{\"error\":\"http_{code}\"}}");
                            format!(
                                "HTTP/1.1 {code} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            )
                        }
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Mock,
            prompts: prompts.clone(),
            notify: notify.clone(),
        }));
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();
        let chat_id = "chat-q-prop";
        core.workspace
            .create_chat(
                chat_id,
                None,
                Some(&core.device_id),
                None,
                Some(root.path().to_string_lossy().into_owned()),
            )
            .unwrap();
        core.org_sync.seed_shares_for_test(vec![cielon_proto::ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: core.device_id.clone(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Proposal queue test".into(),
            org_role: cielon_proto::OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 1,
            role: cielon_proto::ShareRole::Owner,
            members: vec![],
            supports_control_grants: true,
            owner_driven_reason: None,
        }]);
        let handle = core.doc_host.open(chat_id).unwrap();

        let binding = cielon_proto::QueuedProposalApply {
            proposal_id: "prop_1".into(),
            expected_rev_seq: 2,
            reviewed_room_head_seq: Some(10),
            reviewed_conflict_files: vec![],
            reviewed_conflict_proposal_ids: vec![],
            acknowledge_stale: false,
        };

        // 1. Declined on Edge before queue drains -> MUST NOT run, MUST remain queued with ReviewRequired!
        *payload_state.lock().unwrap() = Ok(serde_json::json!({
            "proposals": [{
                "seq": 1, "revSeq": 3, "id": "prop_1", "chatId": chat_id,
                "authorUserId": "u-viewer", "title": "Fix JWT", "rationale": "r",
                "baseHeadSeq": 10, "status": "declined", "createdAt": 1, "updatedAt": 2,
                "changes": [{"id": "c1", "kind": "diff", "filePath": "src/jwt.rs", "diffText": "+ok"}]
            }],
            "headSeq": 3,
            "currentRoomHeadSeq": 10
        }));
        let q1 = core
            .doc_host
            .queue_message_with_config_and_proposal(
                chat_id,
                "Apply prop_1",
                vec![],
                true,
                vec![],
                None,
                Some(binding.clone()),
            )
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "declined queued proposal must never dispatch");
        let rows = handle.doc().read_queue().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, q1);
        assert!(matches!(rows[0].delivery_gate, Some(QueueDeliveryGate::ReviewRequired { .. })));
        assert!(handle.doc().take_queued(&q1).unwrap().is_none(), "ReviewRequired gate must prevent taking unattended");
        assert!(core.doc_host.send_queued_now(chat_id, &q1).await.is_err(), "send_queued_now must reject ReviewRequired item");
        assert!(core.doc_host.steer_queued_now(chat_id, &q1).await.is_err(), "steer_queued_now must reject ReviewRequired item");
        assert!(!handle.queue_paused.load(Ordering::Acquire), "item-level ReviewRequired gate must not poison queue_paused");
        assert!(core.doc_host.remove_queued_message(chat_id, &q1).await.unwrap());

        // 2. Overtaken by another accepted proposal touching src/jwt.rs -> MUST NOT run!
        *payload_state.lock().unwrap() = Ok(serde_json::json!({
            "proposals": [
                {
                    "seq": 1, "revSeq": 2, "id": "prop_1", "chatId": chat_id,
                    "authorUserId": "u-viewer", "title": "Fix JWT", "rationale": "r",
                    "baseHeadSeq": 10, "status": "accepted", "createdAt": 1, "updatedAt": 2,
                    "changes": [{"id": "c1", "kind": "diff", "filePath": "src/jwt.rs", "diffText": "+ok"}]
                },
                {
                    "seq": 2, "revSeq": 4, "id": "prop_conflict", "chatId": chat_id,
                    "authorUserId": "u-other", "title": "Other JWT change", "rationale": "r",
                    "baseHeadSeq": 10, "status": "accepted", "createdAt": 2, "updatedAt": 3,
                    "changes": [{"id": "c1", "kind": "diff", "filePath": "src/jwt.rs", "diffText": "+other"}]
                }
            ],
            "headSeq": 4,
            "currentRoomHeadSeq": 10
        }));
        let q2 = core
            .doc_host
            .queue_message_with_config_and_proposal(
                chat_id,
                "Apply prop_1 conflicted",
                vec![],
                true,
                vec![],
                None,
                Some(binding.clone()),
            )
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "conflicting queued proposal must never dispatch");
        let rows = handle.doc().read_queue().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows[0].delivery_gate, Some(QueueDeliveryGate::ReviewRequired { .. })));
        assert!(core.doc_host.remove_queued_message(chat_id, &q2).await.unwrap());

        // 3. Edge unavailable (503) -> host cannot validate, MUST fail closed with ReviewRequired!
        *payload_state.lock().unwrap() = Err(503);
        let q3 = core
            .doc_host
            .queue_message_with_config_and_proposal(
                chat_id,
                "Apply prop_1 offline",
                vec![],
                true,
                vec![],
                None,
                Some(binding.clone()),
            )
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "unvalidatable queued proposal must fail closed");
        let rows = handle.doc().read_queue().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows[0].delivery_gate, Some(QueueDeliveryGate::ReviewRequired { .. })));
        assert!(core.doc_host.remove_queued_message(chat_id, &q3).await.unwrap());

        // 3b. Ordinary queued message (proposal_apply = None) still dispatches normally even when proposals endpoint is 503!
        let _q_plain = core
            .doc_host
            .queue_message_with_config(chat_id, "Ordinary follow-up", vec![], true, vec![], None)
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("ordinary queued item should dispatch without proposal validation");
        assert!(prompts.lock().unwrap()[0].contains("Ordinary follow-up"));
        prompts.lock().unwrap().clear();
        // Wait for the quick mock turn to finish before draining q4.
        tokio::time::timeout(Duration::from_secs(3), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // 4. Valid matching proposal on Edge -> dispatches cleanly!
        *payload_state.lock().unwrap() = Ok(serde_json::json!({
            "proposals": [{
                "seq": 1, "revSeq": 2, "id": "prop_1", "chatId": chat_id,
                "authorUserId": "u-viewer", "title": "Fix JWT", "rationale": "r",
                "baseHeadSeq": 10, "status": "accepted", "createdAt": 1, "updatedAt": 2,
                "changes": [{"id": "c1", "kind": "diff", "filePath": "src/jwt.rs", "diffText": "+ok"}]
            }],
            "headSeq": 2,
            "currentRoomHeadSeq": 10
        }));
        let _q4 = core
            .doc_host
            .queue_message_with_config_and_proposal(
                chat_id,
                "Apply prop_1 clean",
                vec![],
                true,
                vec![],
                None,
                Some(binding),
            )
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("valid queued proposal should dispatch cleanly");
        assert_eq!(prompts.lock().unwrap().len(), 1);
        assert!(prompts.lock().unwrap()[0].contains("Apply prop_1 clean"));

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn removing_blocked_proposal_preserves_independent_pauses_and_gates_while_unblocking_ordinary_messages() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let payload = serde_json::json!({
            "proposals": [{
                "seq": 1, "revSeq": 3, "id": "prop_1", "chatId": "chat-q-pause",
                "authorUserId": "u-viewer", "title": "Fix JWT", "rationale": "r",
                "baseHeadSeq": 10, "status": "declined", "createdAt": 1, "updatedAt": 2,
                "changes": [{"id": "c1", "kind": "diff", "filePath": "src/jwt.rs", "diffText": "+ok"}]
            }],
            "headSeq": 3,
            "currentRoomHeadSeq": 10
        })
        .to_string();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let body = payload.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Mock,
            prompts: prompts.clone(),
            notify: notify.clone(),
        }));
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();
        let chat_id = "chat-q-pause";
        core.workspace
            .create_chat(
                chat_id,
                None,
                Some(&core.device_id),
                None,
                Some(root.path().to_string_lossy().into_owned()),
            )
            .unwrap();
        core.org_sync.seed_shares_for_test(vec![cielon_proto::ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: core.device_id.clone(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Proposal queue pause test".into(),
            org_role: cielon_proto::OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 1,
            role: cielon_proto::ShareRole::Owner,
            members: vec![],
            supports_control_grants: true,
            owner_driven_reason: None,
        }]);
        let handle = core.doc_host.open(chat_id).unwrap();
        let binding = cielon_proto::QueuedProposalApply {
            proposal_id: "prop_1".into(),
            expected_rev_seq: 2,
            reviewed_room_head_seq: Some(10),
            reviewed_conflict_files: vec![],
            reviewed_conflict_proposal_ids: vec![],
            acknowledge_stale: false,
        };

        // Case A: Declined proposal followed by an ordinary item -> removing the blocked proposal unblocks the ordinary item!
        let q_bad = core
            .doc_host
            .queue_message_with_config_and_proposal(
                chat_id,
                "Apply declined prop",
                vec![],
                true,
                vec![],
                None,
                Some(binding.clone()),
            )
            .unwrap();
        let _q_behind = core
            .doc_host
            .queue_message_with_config(chat_id, "Waiting ordinary message", vec![], true, vec![], None)
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "blocked proposal at head keeps later items held until resolved");
        assert!(core.doc_host.remove_queued_message(chat_id, &q_bad).await.unwrap());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("removing blocked head proposal should let waiting ordinary message dispatch");
        assert!(prompts.lock().unwrap()[0].contains("Waiting ordinary message"));
        prompts.lock().unwrap().clear();
        tokio::time::timeout(Duration::from_secs(3), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // Case B: Independent stop/recovery pause MUST stay paused when removing a blocked proposal!
        let q_bad_2 = core
            .doc_host
            .queue_message_with_config_and_proposal(
                chat_id,
                "Apply declined prop 2",
                vec![],
                true,
                vec![],
                None,
                Some(binding.clone()),
            )
            .unwrap();
        let q_paused_ordinary = core
            .doc_host
            .queue_message_with_config(chat_id, "Must stay paused", vec![], true, vec![], None)
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty());
        handle.queue_paused.store(true, Ordering::Release);
        assert!(core.doc_host.remove_queued_message(chat_id, &q_bad_2).await.unwrap());
        assert!(handle.queue_paused.load(Ordering::Acquire), "remove_queued_message must never blanket-clear independent queue_paused");
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "independently paused queue must not dispatch");
        assert!(core.doc_host.remove_queued_message(chat_id, &q_paused_ordinary).await.unwrap());
        handle.queue_paused.store(false, Ordering::Release);

        // Case C: Removing a blocked proposal ahead of an Editing-gated item MUST still respect the Editing gate!
        let q_bad_3 = core
            .doc_host
            .queue_message_with_config_and_proposal(
                chat_id,
                "Apply declined prop 3",
                vec![],
                true,
                vec![],
                None,
                Some(binding),
            )
            .unwrap();
        let q_editing = core
            .doc_host
            .queue_message_with_config(chat_id, "Being edited", vec![], true, vec![], None)
            .unwrap();
        let lease = core
            .doc_host
            .begin_queued_message_edit(chat_id, &q_editing, &core.device_id, "inst-1")
            .await
            .unwrap();
        assert!(matches!(lease, BeginQueueEditOutcome::Acquired { .. }));
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty());
        assert!(core.doc_host.remove_queued_message(chat_id, &q_bad_3).await.unwrap());
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "Editing gate on next item must remain respected");
        let remaining = handle.doc().read_queue().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, q_editing);
        assert!(matches!(remaining[0].delivery_gate, Some(QueueDeliveryGate::Editing { .. })));

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn control_grants_enforce_one_turn_15m_queued_expiry_revocation_and_unsupported_host() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[derive(Clone)]
        struct MockGrantState {
            scope: String,
            status: String,
            used_turns: u64,
            consumed_cmd: Option<String>,
            dispatched: std::collections::HashSet<String>,
            expired_clock: bool,
        }
        let state = Arc::new(std::sync::Mutex::new(MockGrantState {
            scope: "one_turn".into(),
            status: "approved".into(),
            used_turns: 0,
            consumed_cmd: None,
            dispatched: std::collections::HashSet::new(),
            expired_clock: false,
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_state = state.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let st = srv_state.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first_line = raw.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("");
                    let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("");
                    let (code, json_body) = if path.contains("/command-authors/") {
                        let cmd_id = path.rsplit('/').next().unwrap_or("");
                        (
                            200,
                            serde_json::json!({
                                "commandId": cmd_id,
                                "authorUserId": "u-viewer",
                                "role": "driver",
                                "createdAt": 100
                            }),
                        )
                    } else if path.ends_with("/control-grants/authorize-command") {
                        let req: serde_json::Value =
                            serde_json::from_str(body_str).unwrap_or_default();
                        let cmd_id = req["commandId"].as_str().unwrap_or("").to_string();
                        let mut g = st.lock().unwrap();
                        if g.dispatched.contains(&cmd_id) {
                            (
                                409,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 409,
                                    "reason": "command_already_dispatched",
                                    "message": "replay blocked"
                                }),
                            )
                        } else if g.status == "revoked" {
                            (
                                403,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 403,
                                    "reason": "grant_revoked",
                                    "message": "grant revoked"
                                }),
                            )
                        } else if g.expired_clock || g.status == "expired" {
                            g.status = "expired".into();
                            (
                                403,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 403,
                                    "reason": "grant_expired",
                                    "message": "grant expired"
                                }),
                            )
                        } else if g.scope == "one_turn" && g.used_turns >= 1 {
                            (
                                409,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 409,
                                    "reason": "turn_already_used",
                                    "message": "single turn already consumed"
                                }),
                            )
                        } else {
                            g.dispatched.insert(cmd_id.clone());
                            let consumed = g.scope == "one_turn";
                            if consumed {
                                g.used_turns = 1;
                                g.consumed_cmd = Some(cmd_id);
                                g.status = "expired".into();
                            }
                            (
                                200,
                                serde_json::json!({
                                    "allowed": true,
                                    "statusCode": 200,
                                    "role": "driver",
                                    "grantId": "cg-1",
                                    "grantScope": g.scope,
                                    "consumed": consumed,
                                    "idempotent": false,
                                    "ownerOnlyApprovals": true,
                                    "allowFileWrite": false,
                                    "allowTerminal": false
                                }),
                            )
                        }
                    } else {
                        (200, serde_json::json!({ "ok": true }))
                    };
                    let body = json_body.to_string();
                    let resp = format!(
                        "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Codex,
            prompts: prompts.clone(),
            notify: notify.clone(),
        }));
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-owner")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Codex,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();
        core.doc_host.set_provider_auth_test_override(
            None,
            None,
            std::collections::BTreeMap::from([("OPENAI_API_KEY".into(), "test-key".into())]),
        );
        let chat_id = "chat-ctrl-grant";
        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat(chat_id, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let make_share = |supports_control_grants: bool| ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: core.device_id.clone(),
            host_kind: SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Control Grant Host Test".into(),
            org_role: OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: ShareRole::Owner,
            members: vec![ShareMember {
                user_id: "u-viewer".into(),
                role: ShareRole::Viewer,
                invited_by: "u-owner".into(),
                created_at: 1,
            }],
            supports_control_grants,
            owner_driven_reason: None,
        };
        let handle = core.doc_host.open(chat_id).unwrap();

        // 1. Unsupported host (supports_control_grants = false) MUST fail closed without dispatching!
        core.org_sync.seed_shares_for_test(vec![make_share(false)]);
        let cmd_unsupported = SessionCommandEntry {
            id: "cmd-unsup".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Should fail on legacy host"),
                message_id: "m-unsup".into(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &cmd_unsupported)
            .await
            .unwrap();
        assert_eq!(st, SessionCommandStatus::Rejected);
        assert!(reason.unwrap_or_default().contains("incompatible_host"));
        assert!(prompts.lock().unwrap().is_empty());

        // 2. Supported host with one_turn grant: first turn succeeds, second turn AND replay fail closed!
        core.org_sync.seed_shares_for_test(vec![make_share(true)]);
        let cmd_turn_1 = SessionCommandEntry {
            id: "cmd-one-1".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Single approved turn"),
                message_id: "m-one-1".into(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st1, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &cmd_turn_1)
            .await
            .unwrap();
        assert_eq!(st1, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("approved one_turn command must run");
        assert!(prompts.lock().unwrap()[0].contains("Single approved turn"));
        prompts.lock().unwrap().clear();
        tokio::time::timeout(Duration::from_secs(3), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // Replay of cmd-one-1 MUST be rejected!
        let (st_replay, reason_replay) = core
            .doc_host
            .execute(&core.sessions, &handle, &cmd_turn_1)
            .await
            .unwrap();
        assert_eq!(st_replay, SessionCommandStatus::Rejected);
        assert!(reason_replay.unwrap_or_default().contains("command_already_dispatched"));

        // Second distinct command cmd-one-2 from competing device MUST be rejected!
        let cmd_turn_2 = SessionCommandEntry {
            id: "cmd-one-2".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Second turn should fail"),
                message_id: "m-one-2".into(),
            },
            issued_by: "viewer-device-b".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st2, reason2) = core
            .doc_host
            .execute(&core.sessions, &handle, &cmd_turn_2)
            .await
            .unwrap();
        assert_eq!(st2, SessionCommandStatus::Rejected);
        let r2 = reason2.unwrap_or_default();
        assert!(r2.contains("grant_expired") || r2.contains("turn_already_used"));
        assert!(prompts.lock().unwrap().is_empty());

        // 3. Queued message from Viewer whose 15m grant expires before drain_queue:
        //    MUST NOT run, MUST be dropped cleanly, AND owner's ordinary queued message behind it MUST still run!
        {
            let mut g = state.lock().unwrap();
            g.scope = "fifteen_minutes".into();
            g.status = "approved".into();
            g.expired_clock = true;
        }
        let remote_queued = QueuedMessage {
            id: "q-remote-expired".into(),
            text: "Viewer late queued send".into(),
            attachments: vec![],
            hold_for_turn_end: true,
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        handle.doc().push_queued(&remote_queued).unwrap();
        let _owner_ordinary = core
            .doc_host
            .queue_message_with_config(chat_id, "Owner ordinary queued follow-up", vec![], true, vec![], None)
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("owner ordinary queued item behind expired viewer item must still dispatch");
        {
            let seen = prompts.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].contains("Owner ordinary queued follow-up"));
            assert!(!seen[0].contains("Viewer late queued send"));
        }
        prompts.lock().unwrap().clear();
        tokio::time::timeout(Duration::from_secs(3), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // 4. Local host with active session grant STILL rejects viewer attempting owner-only approval response!
        {
            let mut g = state.lock().unwrap();
            g.scope = "session".into();
            g.status = "approved".into();
            g.expired_clock = false;
        }
        let cmd_approve = SessionCommandEntry {
            id: "cmd-viewer-approve".into(),
            payload: SessionCommandPayload::RespondInput {
                request_id: "req-owner-approval".into(),
                answers: Vec::new(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_app, reason_app) = core
            .doc_host
            .execute(&core.sessions, &handle, &cmd_approve)
            .await
            .unwrap();
        assert_eq!(st_app, SessionCommandStatus::Rejected);
        assert!(reason_app.unwrap_or_default().to_lowercase().contains("owner"));

        // 5. Revoking the session grant before queued dispatch causes queued remote send to fail closed!
        {
            let mut g = state.lock().unwrap();
            g.status = "revoked".into();
        }
        let remote_revoked = QueuedMessage {
            id: "q-remote-revoked".into(),
            text: "Viewer revoked queued send".into(),
            attachments: vec![],
            hold_for_turn_end: true,
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        handle.doc().push_queued(&remote_revoked).unwrap();
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "revoked session grant must fail closed at queued dispatch");
        assert!(handle.doc().read_queue().unwrap().is_empty());

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn control_grants_preserve_one_turn_for_human_notes_and_rejected_decisions_and_defer_once() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        struct GatedHarness {
            prompts: Arc<std::sync::Mutex<Vec<String>>>,
            notify: Arc<tokio::sync::Notify>,
            gate: Arc<tokio::sync::Notify>,
            hold_next: Arc<std::sync::atomic::AtomicBool>,
        }

        #[async_trait]
        impl Harness for GatedHarness {
            fn id(&self) -> HarnessId {
                HarnessId::Mock
            }
            fn display_name(&self) -> &str {
                "Mock"
            }
            fn supports_steering(&self) -> bool {
                true
            }
            fn steering_mode(&self) -> SteeringMode {
                SteeringMode::TurnBoundary
            }
            fn reasoning_levels(&self) -> &[ReasoningLevel] {
                &[ReasoningLevel::Medium]
            }
            async fn models(&self) -> Result<Vec<Model>, HarnessError> {
                Ok(vec![Model {
                    default: true,
                    id: "mock-1".into(),
                    label: "Mock 1".into(),
                    provider: None,
                    description: None,
                    reasoning_levels: vec![ReasoningLevel::Medium],
                    options: vec![],
                }])
            }
            fn access_modes(&self) -> &[AccessMode] {
                &[AccessMode::FullAccess]
            }
            async fn run(
                &self,
                request: RunRequest,
                _controls: RunControls,
            ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
                self.prompts.lock().unwrap().push(request.prompt.clone());
                self.notify.notify_waiters();
                let should_hold = self.hold_next.swap(false, Ordering::AcqRel);
                let gate = self.gate.clone();
                let stream = futures::stream::unfold(0u8, move |step| {
                    let gate = gate.clone();
                    async move {
                        match step {
                            0 => Some((Ok(AgentEvent::TextDelta { text: "ok".into() }), 1)),
                            1 => {
                                if should_hold {
                                    gate.notified().await;
                                }
                                Some((
                                    Ok(AgentEvent::Done {
                                        status: DoneStatus::Completed,
                                        session_id: None,
                                        result: None,
                                        error: None,
                                    }),
                                    2,
                                ))
                            }
                            _ => None,
                        }
                    }
                });
                Ok(Box::pin(stream))
            }
        }

        #[derive(Clone)]
        struct MockGrantState {
            scope: String,
            status: String,
            used_turns: u64,
            reserved_cmd: Option<String>,
            dispatched: std::collections::HashSet<String>,
            auth_calls: Vec<(String, String, Option<String>)>,
        }
        let state = Arc::new(std::sync::Mutex::new(MockGrantState {
            scope: "one_turn".into(),
            status: "approved".into(),
            used_turns: 0,
            reserved_cmd: None,
            dispatched: std::collections::HashSet::new(),
            auth_calls: Vec::new(),
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_state = state.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let st = srv_state.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first_line = raw.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("");
                    let body_str = raw.split("\r\n\r\n").nth(1).unwrap_or("");
                    let (code, json_body) = if path.contains("/command-authors/") {
                        let cmd_id = path.rsplit('/').next().unwrap_or("");
                        let kind = if cmd_id.contains("spoof-human") {
                            Some("human_only")
                        } else if cmd_id.contains("human") {
                            Some("human_only")
                        } else {
                            Some("run")
                        };
                        (
                            200,
                            serde_json::json!({
                                "commandId": cmd_id,
                                "authorUserId": "u-viewer",
                                "role": "driver",
                                "createdAt": 100,
                                "commandKind": kind
                            }),
                        )
                    } else if path.ends_with("/control-grants/authorize-command") {
                        let req: serde_json::Value =
                            serde_json::from_str(body_str).unwrap_or_default();
                        let cmd_id = req["commandId"].as_str().unwrap_or("").to_string();
                        let phase = req["phase"].as_str().unwrap_or("dispatch").to_string();
                        let command_kind = req["commandKind"].as_str().map(str::to_owned);
                        let mut g = st.lock().unwrap();
                        g.auth_calls
                            .push((cmd_id.clone(), phase.clone(), command_kind.clone()));
                        if g.status == "revoked" {
                            (
                                403,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 403,
                                    "reason": "grant_revoked",
                                    "message": "grant revoked"
                                }),
                            )
                        } else if g.status == "expired"
                            || (g.scope == "one_turn" && g.used_turns >= 1)
                        {
                            (
                                409,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 409,
                                    "reason": "turn_already_used",
                                    "message": "single turn already consumed"
                                }),
                            )
                        } else if phase == "check"
                            || command_kind.as_deref() == Some("human_only")
                            || command_kind.as_deref() == Some("other")
                        {
                            if command_kind.as_deref() == Some("other") && g.scope == "one_turn" {
                                (
                                    403,
                                    serde_json::json!({
                                        "allowed": false,
                                        "statusCode": 403,
                                        "reason": "forbidden",
                                        "message": "one_turn only permits run/steer"
                                    }),
                                )
                            } else {
                                (
                                    200,
                                    serde_json::json!({
                                        "allowed": true,
                                        "statusCode": 200,
                                        "role": "driver",
                                        "grantId": "cg-1",
                                        "grantScope": g.scope,
                                        "consumed": false,
                                        "idempotent": false,
                                        "ownerOnlyApprovals": true,
                                        "allowFileWrite": false,
                                        "allowTerminal": false
                                    }),
                                )
                            }
                        } else if g.dispatched.contains(&cmd_id) {
                            (
                                409,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 409,
                                    "reason": "command_already_dispatched",
                                    "message": "replay blocked"
                                }),
                            )
                        } else if phase == "reserve" {
                            if g.scope == "one_turn"
                                && g.reserved_cmd.as_deref().is_some_and(|r| r != cmd_id)
                            {
                                (
                                    409,
                                    serde_json::json!({
                                        "allowed": false,
                                        "statusCode": 409,
                                        "reason": "turn_already_used",
                                        "message": "already reserved"
                                    }),
                                )
                            } else {
                                g.reserved_cmd = Some(cmd_id);
                                (
                                    200,
                                    serde_json::json!({
                                        "allowed": true,
                                        "statusCode": 200,
                                        "role": "driver",
                                        "grantId": "cg-1",
                                        "grantScope": g.scope,
                                        "consumed": false,
                                        "idempotent": false,
                                        "ownerOnlyApprovals": true,
                                        "allowFileWrite": false,
                                        "allowTerminal": false
                                    }),
                                )
                            }
                        } else {
                            g.dispatched.insert(cmd_id.clone());
                            let consumed = g.scope == "one_turn";
                            if consumed {
                                g.used_turns = 1;
                                g.status = "expired".into();
                            }
                            (
                                200,
                                serde_json::json!({
                                    "allowed": true,
                                    "statusCode": 200,
                                    "role": "driver",
                                    "grantId": "cg-1",
                                    "grantScope": g.scope,
                                    "consumed": consumed,
                                    "idempotent": false,
                                    "ownerOnlyApprovals": true,
                                    "allowFileWrite": false,
                                    "allowTerminal": false
                                }),
                            )
                        }
                    } else {
                        (200, serde_json::json!({ "ok": true }))
                    };
                    let body = json_body.to_string();
                    let resp = format!(
                        "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let hold_next = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(GatedHarness {
            prompts: prompts.clone(),
            notify: notify.clone(),
            gate: gate.clone(),
            hold_next: hold_next.clone(),
        }));
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-owner")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();
        let chat_id = "chat-ctrl-defer";
        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat(chat_id, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let share = ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: core.device_id.clone(),
            host_kind: SessionHostKind::OrgCloud,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Control Grant Defer Test".into(),
            org_role: OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: ShareRole::Owner,
            members: vec![ShareMember {
                user_id: "u-viewer".into(),
                role: ShareRole::Viewer,
                invited_by: "u-owner".into(),
                created_at: 1,
            }],
            supports_control_grants: true,
            owner_driven_reason: None,
        };
        core.org_sync.seed_shares_for_test(vec![share]);
        let handle = core.doc_host.open(chat_id).unwrap();

        // 1. Human-only @person note succeeds WITHOUT consuming the single turn.
        let post1 = SessionCommandEntry {
            id: "cmd-human-note".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "@owner check this race".into(),
                message_id: "msg-h1".into(),
                mentions: vec!["u-owner".into()],
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_post, _) = core.doc_host.execute(&core.sessions, &handle, &post1).await.unwrap();
        assert_eq!(st_post, SessionCommandStatus::Applied);
        assert_eq!(state.lock().unwrap().used_turns, 0);
        assert!(prompts.lock().unwrap().is_empty());
        assert!(handle.doc().read_entries_shared().unwrap().iter().any(|m| m.human_only));

        // 2. Rejected RespondInput on owner-only share does NOT consume the single turn.
        let cmd_approve = SessionCommandEntry {
            id: "cmd-viewer-approve".into(),
            payload: SessionCommandPayload::RespondInput {
                request_id: "req-owner-approval".into(),
                answers: Vec::new(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_app, _) = core.doc_host.execute(&core.sessions, &handle, &cmd_approve).await.unwrap();
        assert_eq!(st_app, SessionCommandStatus::Rejected);
        assert_eq!(state.lock().unwrap().used_turns, 0);

        // 3. Command reserved as human_only attempting to Run fails closed with command_kind_mismatch and 0 turns used!
        let spoof_run = SessionCommandEntry {
            id: "cmd-spoof-human".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Spoofed run under human_only id"),
                message_id: "msg-spoof".into(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_spoof, reason_spoof) = core.doc_host.execute(&core.sessions, &handle, &spoof_run).await.unwrap();
        assert_eq!(st_spoof, SessionCommandStatus::Rejected);
        assert!(reason_spoof.unwrap_or_default().contains("command_kind_mismatch"));
        assert_eq!(state.lock().unwrap().used_turns, 0);

        // 4. Genuine host-deferred Run while owner turn is in flight:
        //    First start a held owner turn so viewer's Run defers to hold_until_turn_end.
        hold_next.store(true, Ordering::Release);
        let owner_turn = SessionCommandEntry {
            id: "cmd-owner-busy".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Owner busy turn"),
                message_id: "msg-owner-busy".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .record_local_owner_command(&owner_turn.id, now_ms())
            .unwrap();
        let (st_owner, _) = core.doc_host.execute(&core.sessions, &handle, &owner_turn).await.unwrap();
        assert_eq!(st_owner, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !core.sessions.turn_in_flight(chat_id) || prompts.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // Viewer sends Run while owner turn is in flight -> held in queue, NOT consumed yet!
        let deferred_run = SessionCommandEntry {
            id: "cmd-viewer-deferred-1".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Viewer deferred prompt"),
                message_id: "msg-viewer-deferred-1".into(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_def, why_def) = core.doc_host.execute(&core.sessions, &handle, &deferred_run).await.unwrap();
        assert_eq!(st_def, SessionCommandStatus::Applied);
        assert!(why_def.unwrap_or_default().contains("held"));
        assert_eq!(state.lock().unwrap().used_turns, 0, "deferred Run must not consume one_turn before actual dispatch");
        assert_eq!(
            handle.doc().queued_meta("msg-viewer-deferred-1"),
            Some((Some("u-viewer".into()), Some("cmd-viewer-deferred-1".into())))
        );

        // Revoke the grant while deferred -> finish owner turn -> deferred item MUST be rejected & dropped!
        state.lock().unwrap().status = "revoked".into();
        gate.notify_waiters();
        tokio::time::timeout(Duration::from_secs(2), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        core.doc_host.drain_queue(&handle).await;
        assert!(
            prompts.lock().unwrap().is_empty(),
            "revoked deferred Run must not reach agent, got: {:?}",
            *prompts.lock().unwrap()
        );
        assert!(handle.doc().read_queue().unwrap().is_empty());

        // Re-approve fresh one_turn grant, start another busy turn, defer viewer Run, let turn finish ->
        // consumes ONCE with original commandId and runs!
        {
            let mut g = state.lock().unwrap();
            g.status = "approved".into();
            g.used_turns = 0;
            g.reserved_cmd = None;
            g.dispatched.clear();
            g.auth_calls.clear();
        }
        hold_next.store(true, Ordering::Release);
        let owner_turn_2 = SessionCommandEntry {
            id: "cmd-owner-busy-2".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Owner busy turn 2"),
                message_id: "msg-owner-busy-2".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .record_local_owner_command(&owner_turn_2.id, now_ms())
            .unwrap();
        assert_eq!(
            core.doc_host.execute(&core.sessions, &handle, &owner_turn_2).await.unwrap().0,
            SessionCommandStatus::Applied
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            while !core.sessions.turn_in_flight(chat_id) || prompts.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        let deferred_run_2 = SessionCommandEntry {
            id: "cmd-viewer-deferred-2".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Viewer deferred prompt succeeds"),
                message_id: "msg-viewer-deferred-2".into(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        assert_eq!(
            core.doc_host.execute(&core.sessions, &handle, &deferred_run_2).await.unwrap().0,
            SessionCommandStatus::Applied
        );
        assert_eq!(state.lock().unwrap().used_turns, 0);
        gate.notify_waiters();
        tokio::time::timeout(Duration::from_secs(2), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        core.doc_host.drain_queue(&handle).await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("valid deferred Run must dispatch once owner turn finishes");
        assert!(prompts.lock().unwrap()[0].contains("Viewer deferred prompt succeeds"));
        let g = state.lock().unwrap();
        assert_eq!(g.used_turns, 1, "deferred Run must consume single turn exactly once");
        assert!(
            g.auth_calls
                .iter()
                .any(|(cid, phase, _)| cid == "cmd-viewer-deferred-2" && phase == "dispatch"),
            "dispatch_queued must authorize using original entry.id"
        );
        drop(g);

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn unshare_blocks_pending_and_queued_viewer_work_while_preserving_private_owner_and_outage_recovery() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let grant_ok = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_ok = grant_ok.clone();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let ok_flag = srv_ok.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first_line = raw.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("");
                    let (code, json_body) = if path.contains("/command-authors/") {
                        let cmd_id = path.rsplit('/').next().unwrap_or("");
                        let (uid, role) = if cmd_id.contains("owner") {
                            ("u-owner", "owner")
                        } else {
                            ("u-viewer", "driver")
                        };
                        (
                            200,
                            serde_json::json!({
                                "commandId": cmd_id,
                                "authorUserId": uid,
                                "role": role,
                                "createdAt": 100
                            }),
                        )
                    } else if path.ends_with("/control-grants/authorize-command") {
                        if ok_flag.load(Ordering::Acquire) {
                            (
                                200,
                                serde_json::json!({
                                    "allowed": true,
                                    "statusCode": 200,
                                    "role": "driver",
                                    "grantId": "cg-1",
                                    "grantScope": "session",
                                    "consumed": false,
                                    "idempotent": false,
                                    "ownerOnlyApprovals": true,
                                    "allowFileWrite": false,
                                    "allowTerminal": false
                                }),
                            )
                        } else {
                            (
                                403,
                                serde_json::json!({
                                    "allowed": false,
                                    "statusCode": 403,
                                    "reason": "grant_revoked",
                                    "message": "grant revoked"
                                }),
                            )
                        }
                    } else {
                        (200, serde_json::json!({ "ok": true }))
                    };
                    let body = json_body.to_string();
                    let resp = format!(
                        "HTTP/1.1 {code} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Mock,
            prompts: prompts.clone(),
            notify: notify.clone(),
        }));
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-owner")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();
        let chat_id = "chat-unshare-guard";
        let private_chat = "chat-private-multi";
        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat(chat_id, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        core.workspace
            .create_chat(private_chat, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let share = ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: core.device_id.clone(),
            host_kind: SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Unshare Guard Test".into(),
            org_role: OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: ShareRole::Owner,
            members: vec![ShareMember {
                user_id: "u-viewer".into(),
                role: ShareRole::Viewer,
                invited_by: "u-owner".into(),
                created_at: 1,
            }],
            supports_control_grants: true,
            owner_driven_reason: None,
        };
        core.org_sync.seed_shares_for_test(vec![share.clone()]);
        let handle = core.doc_host.open(chat_id).unwrap();

        // 1. Unshare denies pending remote viewer command!
        core.org_sync.seed_shares_for_test(vec![]);
        let pending_viewer = SessionCommandEntry {
            id: "cmd-viewer-after-unshare".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Viewer pending after unshare"),
                message_id: "msg-after-unshare".into(),
            },
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_unshared, _) = core.doc_host.execute(&core.sessions, &handle, &pending_viewer).await.unwrap();
        assert_eq!(st_unshared, SessionCommandStatus::Rejected);
        assert!(prompts.lock().unwrap().is_empty());

        // 2. Unshare denies queued viewer work (and persists across cleared in-memory queued_authors)!
        let q_viewer = QueuedMessage {
            id: "q-viewer-unshared".into(),
            text: "Viewer queued after unshare".into(),
            attachments: vec![],
            hold_for_turn_end: true,
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        handle.doc().push_queued(&q_viewer).unwrap();
        handle.record_queued_author(&q_viewer.id, Some("u-viewer".into()), None);
        // Simulate restart by dropping the in-memory author map entry while keeping persisted doc queuedMeta!
        let _ = handle.take_queued_author(&q_viewer.id);
        core.doc_host.drain_queue(&handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "queued viewer work must not run after unshare");
        assert!(handle.doc().read_queue().unwrap().is_empty());

        // 3. Same-owner multi-device command on private never-shared chat STILL works!
        let priv_handle = core.doc_host.open(private_chat).unwrap();
        let owner_phone_cmd = SessionCommandEntry {
            id: "cmd-owner-phone".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Owner phone prompt on private chat"),
                message_id: "msg-owner-phone".into(),
            },
            issued_by: "owner-iphone".into(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_priv, _) = core.doc_host.execute(&core.sessions, &priv_handle, &owner_phone_cmd).await.unwrap();
        assert_eq!(st_priv, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("private multi-device owner command must continue working");
        prompts.lock().unwrap().clear();

        // 4. Temporary Edge outage (Disconnected without explicit share removal) preserves recoverable queued work
        //    instead of running unverified OR dropping it!
        let outage_chat = "chat-temp-outage";
        core.workspace
            .create_chat(outage_chat, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let outage_handle = core.doc_host.open(outage_chat).unwrap();
        outage_handle.doc().mark_was_shared().unwrap();
        core.org_sync.set_shares_feed_state_for_test(cielon_proto::SubscriptionState::Disconnected);
        let q_outage = QueuedMessage {
            id: "q-viewer-outage".into(),
            text: "Viewer prompt during transient Edge disconnect".into(),
            attachments: vec![],
            hold_for_turn_end: true,
            issued_by: "viewer-device-a".into(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        outage_handle.doc().push_queued(&q_outage).unwrap();
        outage_handle.record_queued_author(&q_outage.id, Some("u-viewer".into()), None);
        core.doc_host.drain_queue(&outage_handle).await;
        assert!(prompts.lock().unwrap().is_empty(), "must not run while Edge feed is disconnected");
        assert_eq!(
            outage_handle.doc().read_queue().unwrap().len(),
            1,
            "recoverable queued work must be preserved across a transient Edge outage"
        );

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn navigator_set_mission_board_propagates_storage_write_errors_and_restores_previous() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "dev-test".into(),
                default_harness: HarnessId::Mock,
                edge: None,
            },
        );
        let chat_id = "nav-persist-err";
        let initial = cielon_proto::MissionBoard {
            mission_id: "m-1".into(),
            goal: "Initial".into(),
            status: cielon_proto::MissionStatus::Active,
            ..Default::default()
        };
        host.set_mission_board(chat_id, &initial)
            .expect("initial mission board persists cleanly");
        assert_eq!(host.mission_board(chat_id).unwrap(), Some(initial.clone()));

        // Inject a deterministic SQLite write failure on `snapshots` and `snapshot_deltas`.
        let db = rusqlite::Connection::open(dir.path().join("docs.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER fail_snap_ins BEFORE INSERT ON snapshots
             BEGIN SELECT RAISE(ABORT, 'simulated disk write failure'); END;
             CREATE TRIGGER fail_snap_upd BEFORE UPDATE ON snapshots
             BEGIN SELECT RAISE(ABORT, 'simulated disk write failure'); END;
             CREATE TRIGGER fail_delta_ins BEFORE INSERT ON snapshot_deltas
             BEGIN SELECT RAISE(ABORT, 'simulated delta write failure'); END;",
        )
        .unwrap();
        drop(db);

        let paused = cielon_proto::MissionBoard {
            mission_id: "m-1".into(),
            goal: "Paused".into(),
            status: cielon_proto::MissionStatus::PausedGuardrail,
            pause_reason: Some(cielon_proto::MissionPauseReason::ConcurrencyCap { limit: 2 }),
            ..Default::default()
        };
        let err = host
            .set_mission_board(chat_id, &paused)
            .expect_err("storage write failure MUST propagate from set_mission_board");
        assert!(
            err.to_string().contains("simulated") || err.to_string().contains("snapshot"),
            "unexpected error: {err}"
        );
        // In-memory board is restored to the last durably persisted state.
        assert_eq!(host.mission_board(chat_id).unwrap(), Some(initial));
        host.shutdown_workers().await;
    }

    struct ConfigurableCaptureHarness {
        id: HarnessId,
        prompts: Arc<std::sync::Mutex<Vec<(HarnessId, String)>>>,
        notify: Arc<tokio::sync::Notify>,
        gate: Option<Arc<tokio::sync::Notify>>,
    }

    #[async_trait]
    impl Harness for ConfigurableCaptureHarness {
        fn id(&self) -> HarnessId {
            self.id
        }
        fn display_name(&self) -> &str {
            match self.id {
                HarnessId::Antigravity => "Antigravity",
                HarnessId::Codex => "Codex",
                HarnessId::ClaudeCode => "Claude Code",
                _ => "Mock",
            }
        }
        fn supports_steering(&self) -> bool {
            true
        }
        fn steering_mode(&self) -> SteeringMode {
            SteeringMode::StepBoundary
        }
        fn reasoning_levels(&self) -> &[ReasoningLevel] {
            &[ReasoningLevel::Medium]
        }
        async fn models(&self) -> Result<Vec<Model>, HarnessError> {
            Ok(vec![Model {
                default: true,
                id: "model-1".into(),
                label: "Model 1".into(),
                provider: None,
                description: None,
                reasoning_levels: vec![ReasoningLevel::Medium],
                options: vec![],
            }])
        }
        fn access_modes(&self) -> &[AccessMode] {
            &[AccessMode::FullAccess]
        }
        async fn run(
            &self,
            request: RunRequest,
            _controls: RunControls,
        ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
            self.prompts
                .lock()
                .unwrap()
                .push((self.id, request.prompt.clone()));
            self.notify.notify_waiters();
            let gate = self.gate.clone();
            let first = futures::stream::once(async {
                Ok(AgentEvent::TextDelta { text: "ok".into() })
            });
            let rest = futures::stream::once(async move {
                if let Some(gate) = gate {
                    gate.notified().await;
                }
                Ok(AgentEvent::Done {
                    status: DoneStatus::Completed,
                    result: None,
                    error: None,
                    session_id: None,
                })
            });
            Ok(Box::pin(futures::StreamExt::chain(first, rest)))
        }
    }

    #[test]
    fn antigravity_uses_non_consumer_auth_classifies_auth_modes() {
        let no_env = |_: &str| -> Option<String> { None };
        let empty_home = tempfile::tempdir().unwrap();
        let base_req = dummy_run_req("/tmp", "hello");

        // Default / empty home -> false on Local, PersonalCloud, and Unknown.
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(empty_home.path()),
            no_env,
        ));
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::PersonalCloud,
            Some(&base_req),
            Some(empty_home.path()),
            no_env,
        ));
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Unknown,
            Some(&base_req),
            None,
            no_env,
        ));

        // Explicit oauth-personal in antigravity-acp/settings.json -> false even with
        // stray GEMINI_API_KEY or GOOGLE_CLOUD_PROJECT in env (Bug 2).
        let oauth_acp_home = tempfile::tempdir().unwrap();
        let acp_dir = oauth_acp_home.path().join("antigravity-acp");
        std::fs::create_dir_all(&acp_dir).unwrap();
        std::fs::write(
            acp_dir.join("settings.json"),
            r#"{"auth": {"type": "oauth-personal"}}"#,
        )
        .unwrap();
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_acp_home.path()),
            no_env,
        ));
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_acp_home.path()),
            |k| (k == "GEMINI_API_KEY").then(|| "AIza-stray-key".into()),
        ));
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_acp_home.path()),
            |k| (k == "GOOGLE_CLOUD_PROJECT").then(|| "stray-gcp-proj".into()),
        ));

        // Explicit oauth-personal / oauth-business in antigravity-cli/settings.json fails closed
        // even if a stale antigravity-acp/settings.json has gemini-api-key OR env has GEMINI_API_KEY.
        let oauth_cli_home = tempfile::tempdir().unwrap();
        let cli_dir = oauth_cli_home.path().join("antigravity-cli");
        let stale_acp_dir = oauth_cli_home.path().join("antigravity-acp");
        std::fs::create_dir_all(&cli_dir).unwrap();
        std::fs::create_dir_all(&stale_acp_dir).unwrap();
        std::fs::write(
            cli_dir.join("settings.json"),
            r#"{"auth": {"type": "oauth-personal"}}"#,
        )
        .unwrap();
        std::fs::write(
            stale_acp_dir.join("settings.json"),
            r#"{"auth": {"type": "gemini-api-key"}}"#,
        )
        .unwrap();
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_cli_home.path()),
            |k| (k == "GEMINI_API_KEY").then(|| "AIza-stray-key".into()),
        ));
        std::fs::write(
            cli_dir.join("settings.json"),
            r#"{"auth": {"type": "oauth-business"}}"#,
        )
        .unwrap();
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_cli_home.path()),
            |k| (k == "GEMINI_API_KEY").then(|| "AIza-stray-key".into()),
        ));

        // Blank GEMINI_API_KEY does not count.
        let mut blank_key_req = dummy_run_req("/tmp", "hello");
        blank_key_req
            .env
            .insert("GEMINI_API_KEY".into(), "   ".into());
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&blank_key_req),
            Some(empty_home.path()),
            no_env,
        ));

        // When settings.json has no auth method, GEMINI_API_KEY in request.env or process env -> true,
        // but bare GOOGLE_CLOUD_PROJECT alone MUST return false (Bug 2).
        let mut key_req = dummy_run_req("/tmp", "hello");
        key_req
            .env
            .insert("GEMINI_API_KEY".into(), "AIza-test-key".into());
        assert!(antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&key_req),
            Some(empty_home.path()),
            no_env,
        ));
        assert!(antigravity_uses_non_consumer_auth(
            SessionHostKind::Local,
            Some(&key_req),
            Some(empty_home.path()),
        ));
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&key_req),
            Some(oauth_acp_home.path()),
            no_env,
        ));

        let mut gcp_req = dummy_run_req("/tmp", "hello");
        gcp_req
            .env
            .insert("GOOGLE_CLOUD_PROJECT".into(), "my-enterprise-proj".into());
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&gcp_req),
            Some(empty_home.path()),
            no_env,
        ));
        assert!(antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(empty_home.path()),
            |k| (k == "GEMINI_API_KEY").then(|| "AIza-env-key".into()),
        ));
        assert!(!antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(empty_home.path()),
            |k| (k == "GOOGLE_CLOUD_PROJECT").then(|| "enterprise-adc-proj".into()),
        ));

        // gemini-api-key in antigravity-acp/settings.json -> true.
        let api_key_acp_home = tempfile::tempdir().unwrap();
        let dir = api_key_acp_home.path().join("antigravity-acp");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"auth": {"type": "gemini-api-key"}}"#,
        )
        .unwrap();
        assert!(antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(api_key_acp_home.path()),
            no_env,
        ));
        assert!(antigravity_uses_non_consumer_auth(
            SessionHostKind::Local,
            Some(&base_req),
            Some(api_key_acp_home.path()),
        ));

        // gemini-api-key in antigravity-cli/settings.json -> true.
        let api_key_cli_home = tempfile::tempdir().unwrap();
        let dir = api_key_cli_home.path().join("antigravity-cli");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"auth": {"type": "gemini-api-key"}}"#,
        )
        .unwrap();
        assert!(antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(api_key_cli_home.path()),
            no_env,
        ));

        // agent-platform and vertex-ai alias in settings.json -> true.
        for (subdir, method) in [
            ("antigravity-acp", "agent-platform"),
            ("antigravity-cli", "agent-platform"),
            ("antigravity-acp", "vertex-ai"),
            ("antigravity-cli", "vertex-ai"),
        ] {
            let enterprise_home = tempfile::tempdir().unwrap();
            let dir = enterprise_home.path().join(subdir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("settings.json"),
                format!(r#"{{"auth": {{"type": "{method}"}}}}"#),
            )
            .unwrap();
            assert!(
                antigravity_uses_non_consumer_auth_with_env(
                    SessionHostKind::Local,
                    Some(&base_req),
                    Some(enterprise_home.path()),
                    no_env,
                ),
                "{subdir} with {method} should count as non-consumer auth"
            );
            assert!(antigravity_uses_non_consumer_auth(
                SessionHostKind::Local,
                Some(&base_req),
                Some(enterprise_home.path()),
            ));
        }

        // OrgCloud always returns true (Org Cloud only uses org GEMINI_API_KEY).
        assert!(antigravity_uses_non_consumer_auth_with_env(
            SessionHostKind::OrgCloud,
            Some(&base_req),
            Some(oauth_acp_home.path()),
            no_env,
        ));
        assert!(antigravity_uses_non_consumer_auth(
            SessionHostKind::OrgCloud,
            None,
            None,
        ));
    }

    #[tokio::test]
    async fn consumer_antigravity_blocks_non_owner_driver_run_and_steer_but_allows_owner_and_non_consumer_auth() {
        let mut authors = HashMap::new();
        for cmd_id in [
            "cmd-driver-run-local",
            "cmd-driver-run-spoof-env",
            "cmd-driver-steer-idle",
            "cmd-driver-steer-live",
            "cmd-driver-post",
            "cmd-driver-run-personal-cloud",
            "cmd-driver-run-stray-env-with-oauth",
            "cmd-driver-run-bare-gcp",
            "cmd-driver-run-api-key-env",
            "cmd-driver-steer-api-key-env",
            "cmd-driver-run-settings-key",
            "cmd-driver-run-org-cloud",
            "cmd-driver-run-mock",
        ] {
            authors.insert(
                cmd_id.into(),
                serde_json::json!({
                    "commandId": cmd_id,
                    "authorUserId": "u-alice",
                    "role": "driver",
                    "createdAt": 100
                }),
            );
        }
        let (addr, server) = spawn_author_edge_stub(authors).await;

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::<(HarnessId, String)>::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let agy_gate = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(ConfigurableCaptureHarness {
            id: HarnessId::Antigravity,
            prompts: prompts.clone(),
            notify: notify.clone(),
            gate: Some(agy_gate.clone()),
        }));
        registry.register(Arc::new(ConfigurableCaptureHarness {
            id: HarnessId::Mock,
            prompts: prompts.clone(),
            notify: notify.clone(),
            gate: None,
        }));

        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Antigravity,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();

        let consumer_home = tempfile::tempdir().unwrap();
        let consumer_acp = consumer_home.path().join("antigravity-acp");
        std::fs::create_dir_all(&consumer_acp).unwrap();
        std::fs::write(
            consumer_acp.join("settings.json"),
            r#"{"auth": {"type": "oauth-personal"}}"#,
        )
        .unwrap();
        core.doc_host.set_antigravity_auth_test_override(
            Some(consumer_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );

        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat("c-shared", None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        core.workspace
            .set_chat_config(
                "c-shared",
                &cielon_proto::ChatConfig {
                    harness: HarnessId::Antigravity,
                    model: Some("model-1".into()),
                    reasoning: None,
                    unrecognized_reasoning: None,
                    unrecognized_sandbox: None,
                    model_options: Default::default(),
                    sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                    access: AccessMode::FullAccess,
                    plan: false,
                },
            )
            .unwrap();
        core.org_sync.register_member_name("u-alice", "Alice");
        core.org_sync.register_member_name("u-owner", "Owner");
        let members = vec![
            ShareMember {
                user_id: "u-owner".into(),
                role: ShareRole::Owner,
                invited_by: "u-owner".into(),
                created_at: 1,
            },
            ShareMember {
                user_id: "u-alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 2,
            },
        ];
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, true, members.clone())]);

        let handle = core.doc_host.open("c-shared").unwrap();

        let agy_req = |prompt: &str| {
            let mut req = dummy_run_req(&cwd, prompt);
            req.harness = Some(HarnessId::Antigravity);
            req
        };

        // 1. Non-owner Driver Run on local consumer OAuth Antigravity thread is rejected.
        let driver_run = SessionCommandEntry {
            id: "cmd-driver-run-local".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Driver local run"),
                message_id: "msg-driver-local".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 100,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());
        assert!(
            handle
                .doc()
                .read_entries()
                .unwrap()
                .iter()
                .all(|e| e.id != "msg-driver-local"),
            "rejected driver run must not write a user message"
        );

        // 2. Untrusted remote Driver cannot bypass the gate by smuggling GEMINI_API_KEY in request.env.
        let mut spoofed_req = agy_req("Spoofed key run");
        spoofed_req
            .env
            .insert("GEMINI_API_KEY".into(), "spoofed-key".into());
        let driver_spoof_run = SessionCommandEntry {
            id: "cmd-driver-run-spoof-env".into(),
            payload: SessionCommandPayload::Run {
                request: spoofed_req,
                message_id: "msg-driver-spoof".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 101,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_spoof_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 3. Non-owner Driver Steer (idle fallback) on local consumer Antigravity thread is rejected.
        let driver_steer_idle = SessionCommandEntry {
            id: "cmd-driver-steer-idle".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver idle steer".into(),
                message_id: Some("msg-driver-steer-idle".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 102,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_steer_idle)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 4. Human-only PostMessage from non-owner Driver is never blocked.
        let driver_post = SessionCommandEntry {
            id: "cmd-driver-post".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "@owner check line 42".into(),
                message_id: "msg-driver-post".into(),
                mentions: Vec::new(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 103,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_post)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        assert!(prompts.lock().unwrap().is_empty());

        // 5. Owner Run on the same consumer Antigravity thread passes the gate;
        //    while live, non-owner Driver Steer is still rejected without queuing.
        let owner_run = SessionCommandEntry {
            id: "cmd-owner-run".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Owner run"),
                message_id: "msg-owner-1".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: 104,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .record_local_owner_command(&owner_run.id, now_ms())
            .unwrap();
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &owner_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("owner run should reach Antigravity harness");
        assert_eq!(prompts.lock().unwrap()[0].0, HarnessId::Antigravity);

        let driver_steer_live = SessionCommandEntry {
            id: "cmd-driver-steer-live".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver live steer".into(),
                message_id: Some("msg-driver-steer-live".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 105,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_steer_live)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION));
        assert!(
            handle.doc().read_queue().unwrap().is_empty(),
            "rejected live steer must not be held in queue"
        );

        // Release owner's turn and wait for idle.
        agy_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owner turn should complete");
        prompts.lock().unwrap().clear();

        // 6. PersonalCloud with consumer OAuth also blocks non-owner Driver Run.
        let mut personal_cloud_share = shared_summary(&core.device_id, false, members.clone());
        personal_cloud_share.host_kind = SessionHostKind::PersonalCloud;
        core.org_sync
            .seed_shares_for_test(vec![personal_cloud_share]);
        let driver_pc_run = SessionCommandEntry {
            id: "cmd-driver-run-personal-cloud".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Driver PersonalCloud run"),
                message_id: "msg-driver-pc".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 106,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_pc_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 7a. Explicit oauth-personal in settings.json MUST stay blocked even when host env
        //     has stray GEMINI_API_KEY or GOOGLE_CLOUD_PROJECT (Bug 2).
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, true, members.clone())]);
        core.doc_host.set_antigravity_auth_test_override(
            Some(consumer_home.path().to_path_buf()),
            std::collections::BTreeMap::from([
                ("GEMINI_API_KEY".into(), "AIza-stray-host-key".into()),
                ("GOOGLE_CLOUD_PROJECT".into(), "stray-proj".into()),
            ]),
        );
        let driver_stray_env = SessionCommandEntry {
            id: "cmd-driver-run-stray-env-with-oauth".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Driver with stray env over oauth-personal"),
                message_id: "msg-driver-stray-env".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 106,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_stray_env)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 7b. Bare GOOGLE_CLOUD_PROJECT without enterprise settings.json MUST stay blocked (Bug 2).
        let empty_home = tempfile::tempdir().unwrap();
        core.doc_host.set_antigravity_auth_test_override(
            Some(empty_home.path().to_path_buf()),
            std::collections::BTreeMap::from([("GOOGLE_CLOUD_PROJECT".into(), "bare-gcp".into())]),
        );
        let driver_bare_gcp = SessionCommandEntry {
            id: "cmd-driver-run-bare-gcp".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Driver with bare GOOGLE_CLOUD_PROJECT"),
                message_id: "msg-driver-bare-gcp".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 106,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_bare_gcp)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 7c. Local Antigravity thread WITH host GEMINI_API_KEY and no OAuth settings.json
        //     allows non-owner Driver Run & Steer.
        core.doc_host.set_antigravity_auth_test_override(
            Some(empty_home.path().to_path_buf()),
            std::collections::BTreeMap::from([(
                "GEMINI_API_KEY".into(),
                "AIza-host-configured".into(),
            )]),
        );
        let driver_key_run = SessionCommandEntry {
            id: "cmd-driver-run-api-key-env".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Driver with host GEMINI_API_KEY"),
                message_id: "msg-driver-key-1".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 107,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_key_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("driver run with host GEMINI_API_KEY should reach Antigravity");
        agy_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        let driver_key_steer = SessionCommandEntry {
            id: "cmd-driver-steer-api-key-env".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver steer with host GEMINI_API_KEY".into(),
                message_id: Some("msg-driver-key-steer".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 108,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_key_steer)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("driver steer with host GEMINI_API_KEY should reach Antigravity");
        agy_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 8. Local Antigravity thread with gemini-api-key in antigravity-cli/settings.json allows Driver.
        let cli_key_home = tempfile::tempdir().unwrap();
        let cli_dir = cli_key_home.path().join("antigravity-cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        std::fs::write(
            cli_dir.join("settings.json"),
            r#"{"auth": {"type": "gemini-api-key"}}"#,
        )
        .unwrap();
        core.doc_host.set_antigravity_auth_test_override(
            Some(cli_key_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );
        let driver_settings_run = SessionCommandEntry {
            id: "cmd-driver-run-settings-key".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Driver with settings gemini-api-key"),
                message_id: "msg-driver-settings".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 109,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_settings_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("driver run with settings gemini-api-key should reach Antigravity");
        agy_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 9. OrgCloud Antigravity thread allows non-owner Driver even without local key/settings.
        core.doc_host.set_antigravity_auth_test_override(
            Some(consumer_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );
        let mut org_cloud_share = shared_summary(&core.device_id, false, members.clone());
        org_cloud_share.host_kind = SessionHostKind::OrgCloud;
        core.org_sync.seed_shares_for_test(vec![org_cloud_share]);
        let driver_org_run = SessionCommandEntry {
            id: "cmd-driver-run-org-cloud".into(),
            payload: SessionCommandPayload::Run {
                request: agy_req("Driver on OrgCloud"),
                message_id: "msg-driver-org-cloud".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 110,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_org_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("driver run on OrgCloud Antigravity should succeed");
        agy_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 10. Switching to a harness with no verified provenance remains owner-only.
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, true, members)]);
        core.workspace
            .set_chat_config(
                "c-shared",
                &cielon_proto::ChatConfig {
                    harness: HarnessId::Mock,
                    model: Some("model-1".into()),
                    reasoning: None,
                    unrecognized_reasoning: None,
                    unrecognized_sandbox: None,
                    model_options: Default::default(),
                    sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                    access: AccessMode::FullAccess,
                    plan: false,
                },
            )
            .unwrap();
        let driver_mock_run = SessionCommandEntry {
            id: "cmd-driver-run-mock".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Driver on non-Antigravity harness"),
                message_id: "msg-driver-mock".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 111,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_mock_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(
            reason.as_deref(),
            Some(UNVERIFIED_SHARED_DRIVER_TOS_REJECTION)
        );
        assert!(prompts.lock().unwrap().is_empty());

        core.shutdown().await;
        server.abort();
    }

    #[test]
    fn codex_uses_non_consumer_auth_classifies_auth_modes() {
        let no_env = |_: &str| -> Option<String> { None };
        let empty_home = tempfile::tempdir().unwrap();
        let base_req = dummy_run_req("/tmp", "hello");

        // Empty / missing auth.json -> false on Local, PersonalCloud, and Unknown.
        assert!(!codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(empty_home.path()),
            no_env,
        ));
        assert!(!codex_uses_non_consumer_auth_with_env(
            SessionHostKind::PersonalCloud,
            Some(&base_req),
            Some(empty_home.path()),
            no_env,
        ));
        assert!(!codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Unknown,
            Some(&base_req),
            Some(empty_home.path()),
            no_env,
        ));

        // ChatGPT OAuth tokens in $HOME/.codex/auth.json -> false.
        let oauth_home = tempfile::tempdir().unwrap();
        let oauth_codex = oauth_home.path().join(".codex");
        std::fs::create_dir_all(&oauth_codex).unwrap();
        std::fs::write(
            oauth_codex.join("auth.json"),
            r#"{"OPENAI_API_KEY": null, "tokens": {"access_token": "ey-chatgpt"}}"#,
        )
        .unwrap();
        assert!(!codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_home.path()),
            no_env,
        ));

        // Blank OPENAI_API_KEY in auth.json or env does not count.
        let blank_home = tempfile::tempdir().unwrap();
        let blank_codex = blank_home.path().join(".codex");
        std::fs::create_dir_all(&blank_codex).unwrap();
        std::fs::write(
            blank_codex.join("auth.json"),
            r#"{"OPENAI_API_KEY": "   "}"#,
        )
        .unwrap();
        let mut blank_req = dummy_run_req("/tmp", "hello");
        blank_req
            .env
            .insert("OPENAI_API_KEY".into(), "   ".into());
        blank_req.env.insert("CODEX_API_KEY".into(), "".into());
        assert!(!codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&blank_req),
            Some(blank_home.path()),
            no_env,
        ));

        // Non-empty OPENAI_API_KEY in $HOME/.codex/auth.json -> true.
        let apikey_home = tempfile::tempdir().unwrap();
        let apikey_codex = apikey_home.path().join(".codex");
        std::fs::create_dir_all(&apikey_codex).unwrap();
        std::fs::write(
            apikey_codex.join("auth.json"),
            r#"{"OPENAI_API_KEY": "sk-test-codex-home"}"#,
        )
        .unwrap();
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(apikey_home.path()),
            no_env,
        ));

        // CODEX_HOME pointing to ChatGPT OAuth fails closed even if $HOME/.codex/auth.json has OPENAI_API_KEY.
        let oauth_codex_home_str = oauth_codex.to_string_lossy().into_owned();
        assert!(!codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(apikey_home.path()),
            |k| (k == "CODEX_HOME").then(|| oauth_codex_home_str.clone()),
        ));

        // CODEX_HOME pointing to API-key auth.json -> true (via env or request.env).
        let apikey_codex_home_str = apikey_codex.to_string_lossy().into_owned();
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_home.path()),
            |k| (k == "CODEX_HOME").then(|| apikey_codex_home_str.clone()),
        ));
        let mut codex_home_req = dummy_run_req("/tmp", "hello");
        codex_home_req
            .env
            .insert("CODEX_HOME".into(), apikey_codex_home_str);
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&codex_home_req),
            Some(oauth_home.path()),
            no_env,
        ));

        // OPENAI_API_KEY and CODEX_API_KEY in request.env or process env -> true.
        let mut openai_req = dummy_run_req("/tmp", "hello");
        openai_req
            .env
            .insert("OPENAI_API_KEY".into(), "sk-req-key".into());
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&openai_req),
            Some(oauth_home.path()),
            no_env,
        ));
        let mut codex_key_req = dummy_run_req("/tmp", "hello");
        codex_key_req
            .env
            .insert("CODEX_API_KEY".into(), "sk-codex-req-key".into());
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&codex_key_req),
            Some(oauth_home.path()),
            no_env,
        ));
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_home.path()),
            |k| (k == "OPENAI_API_KEY").then(|| "sk-env-key".into()),
        ));
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            Some(oauth_home.path()),
            |k| (k == "CODEX_API_KEY").then(|| "sk-codex-env-key".into()),
        ));

        // OrgCloud always returns true.
        assert!(codex_uses_non_consumer_auth_with_env(
            SessionHostKind::OrgCloud,
            Some(&base_req),
            Some(oauth_home.path()),
            no_env,
        ));
        assert!(codex_uses_non_consumer_auth(
            SessionHostKind::OrgCloud,
            None,
            None,
        ));
    }

    #[test]
    fn claude_uses_non_consumer_auth_classifies_auth_modes() {
        let no_env = |_: &str| -> Option<String> { None };
        let base_req = dummy_run_req("/tmp", "hello");

        // Default / no env -> false on Local, PersonalCloud, Unknown.
        assert!(!claude_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&base_req),
            no_env,
        ));
        assert!(!claude_uses_non_consumer_auth_with_env(
            SessionHostKind::PersonalCloud,
            Some(&base_req),
            no_env,
        ));
        assert!(!claude_uses_non_consumer_auth_with_env(
            SessionHostKind::Unknown,
            Some(&base_req),
            no_env,
        ));

        // CLAUDE_CODE_OAUTH_TOKEN is consumer OAuth and MUST NOT satisfy non-consumer auth.
        let mut oauth_req = dummy_run_req("/tmp", "hello");
        oauth_req
            .env
            .insert("CLAUDE_CODE_OAUTH_TOKEN".into(), "sk-ant-oat01-consumer".into());
        assert!(!claude_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&oauth_req),
            |k| (k == "CLAUDE_CODE_OAUTH_TOKEN").then(|| "sk-ant-oat01-consumer".into()),
        ));

        // Blank keys and non-truthy enterprise flags do not count.
        let mut falsy_req = dummy_run_req("/tmp", "hello");
        falsy_req
            .env
            .insert("ANTHROPIC_API_KEY".into(), "  ".into());
        falsy_req
            .env
            .insert("ANTHROPIC_AUTH_TOKEN".into(), "".into());
        falsy_req
            .env
            .insert("CLAUDE_CODE_USE_BEDROCK".into(), "0".into());
        falsy_req
            .env
            .insert("CLAUDE_CODE_USE_VERTEX".into(), "false".into());
        falsy_req
            .env
            .insert("CLAUDE_CODE_USE_FOUNDRY".into(), "yes".into());
        assert!(!claude_uses_non_consumer_auth_with_env(
            SessionHostKind::Local,
            Some(&falsy_req),
            no_env,
        ));

        // ANTHROPIC_API_KEY and ANTHROPIC_AUTH_TOKEN -> true.
        for key in ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"] {
            let mut req = dummy_run_req("/tmp", "hello");
            req.env.insert(key.into(), "sk-ant-test".into());
            assert!(
                claude_uses_non_consumer_auth_with_env(SessionHostKind::Local, Some(&req), no_env),
                "{key} in request.env should count as non-consumer auth"
            );
            assert!(
                claude_uses_non_consumer_auth_with_env(
                    SessionHostKind::Local,
                    Some(&base_req),
                    |k| (k == key).then(|| "sk-ant-env".into()),
                ),
                "{key} in process env should count as non-consumer auth"
            );
        }

        // Bedrock, Vertex, and Foundry truthy ("1" / "true" / "TRUE") -> true.
        for key in [
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ] {
            for val in ["1", "true", "TRUE", " 1 "] {
                let mut req = dummy_run_req("/tmp", "hello");
                req.env.insert(key.into(), val.into());
                assert!(
                    claude_uses_non_consumer_auth_with_env(
                        SessionHostKind::Local,
                        Some(&req),
                        no_env,
                    ),
                    "{key}={val} in request.env should count as non-consumer auth"
                );
                assert!(
                    claude_uses_non_consumer_auth_with_env(
                        SessionHostKind::Local,
                        Some(&base_req),
                        |k| (k == key).then(|| val.into()),
                    ),
                    "{key}={val} in process env should count as non-consumer auth"
                );
            }
        }

        // OrgCloud always returns true.
        assert!(claude_uses_non_consumer_auth_with_env(
            SessionHostKind::OrgCloud,
            Some(&base_req),
            no_env,
        ));
        assert!(claude_uses_non_consumer_auth(
            SessionHostKind::OrgCloud,
            None,
        ));
    }

    #[tokio::test]
    async fn consumer_codex_blocks_non_owner_driver_run_steer_and_queued_but_allows_owner_and_non_consumer_auth() {
        let mut authors = HashMap::new();
        for cmd_id in [
            "cmd-codex-driver-run-local",
            "cmd-codex-driver-run-spoof-env",
            "cmd-codex-driver-steer-idle",
            "cmd-codex-driver-steer-live",
            "cmd-codex-driver-post",
            "cmd-codex-driver-queued",
            "cmd-codex-driver-run-personal-cloud",
            "cmd-codex-driver-run-openai-env",
            "cmd-codex-driver-steer-openai-env",
            "cmd-codex-driver-run-codex-env",
            "cmd-codex-driver-run-auth-json",
            "cmd-codex-driver-run-org-cloud",
        ] {
            authors.insert(
                cmd_id.into(),
                serde_json::json!({
                    "commandId": cmd_id,
                    "authorUserId": "u-alice",
                    "role": "driver",
                    "createdAt": 100
                }),
            );
        }
        let (addr, server) = spawn_author_edge_stub(authors).await;

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::<(HarnessId, String)>::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let codex_gate = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(ConfigurableCaptureHarness {
            id: HarnessId::Codex,
            prompts: prompts.clone(),
            notify: notify.clone(),
            gate: Some(codex_gate.clone()),
        }));

        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Codex,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();

        let oauth_home = tempfile::tempdir().unwrap();
        let oauth_codex = oauth_home.path().join(".codex");
        std::fs::create_dir_all(&oauth_codex).unwrap();
        std::fs::write(
            oauth_codex.join("auth.json"),
            r#"{"OPENAI_API_KEY": null, "tokens": {"access_token": "ey-chatgpt-oauth"}}"#,
        )
        .unwrap();
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(oauth_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );

        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat("c-shared", None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        core.workspace
            .set_chat_config(
                "c-shared",
                &cielon_proto::ChatConfig {
                    harness: HarnessId::Codex,
                    model: Some("model-1".into()),
                    reasoning: None,
                    unrecognized_reasoning: None,
                    unrecognized_sandbox: None,
                    model_options: Default::default(),
                    sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                    access: AccessMode::FullAccess,
                    plan: false,
                },
            )
            .unwrap();
        core.org_sync.register_member_name("u-alice", "Alice");
        core.org_sync.register_member_name("u-owner", "Owner");
        let members = vec![
            ShareMember {
                user_id: "u-owner".into(),
                role: ShareRole::Owner,
                invited_by: "u-owner".into(),
                created_at: 1,
            },
            ShareMember {
                user_id: "u-alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 2,
            },
        ];
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, true, members.clone())]);

        let handle = core.doc_host.open("c-shared").unwrap();

        let codex_req = |prompt: &str| {
            let mut req = dummy_run_req(&cwd, prompt);
            req.harness = Some(HarnessId::Codex);
            req
        };

        // 1. Non-owner Driver Run on local consumer ChatGPT OAuth Codex thread is rejected.
        let driver_run = SessionCommandEntry {
            id: "cmd-codex-driver-run-local".into(),
            payload: SessionCommandPayload::Run {
                request: codex_req("Driver local Codex run"),
                message_id: "msg-codex-driver-local".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 100,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CODEX_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 2. Remote Driver cannot bypass the gate by smuggling OPENAI_API_KEY, CODEX_API_KEY, or CODEX_HOME in request.env.
        let spoof_codex_dir = tempfile::tempdir().unwrap();
        std::fs::write(
            spoof_codex_dir.path().join("auth.json"),
            r#"{"OPENAI_API_KEY": "sk-spoofed-dir"}"#,
        )
        .unwrap();
        let mut spoofed_req = codex_req("Spoofed Codex env run");
        spoofed_req
            .env
            .insert("OPENAI_API_KEY".into(), "sk-spoofed".into());
        spoofed_req
            .env
            .insert("CODEX_API_KEY".into(), "sk-spoofed-2".into());
        spoofed_req.env.insert(
            "CODEX_HOME".into(),
            spoof_codex_dir.path().to_string_lossy().into_owned(),
        );
        let driver_spoof_run = SessionCommandEntry {
            id: "cmd-codex-driver-run-spoof-env".into(),
            payload: SessionCommandPayload::Run {
                request: spoofed_req,
                message_id: "msg-codex-driver-spoof".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 101,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_spoof_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CODEX_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 3. Non-owner Driver Steer (idle fallback) on consumer Codex is rejected.
        let driver_steer_idle = SessionCommandEntry {
            id: "cmd-codex-driver-steer-idle".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver idle steer".into(),
                message_id: Some("msg-codex-steer-idle".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 102,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_steer_idle)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CODEX_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 4. Queued Driver message on consumer Codex is rejected with PermissionDenied and OpenAI ToS message.
        handle
            .doc()
            .push_queued(&QueuedMessage {
                id: "msg-codex-queued".into(),
                text: "Queued driver prompt".into(),
                attachments: Vec::new(),
                hold_for_turn_end: false,
                issued_by: "remote-driver-dev".into(),
                issued_at: 103,
                edited_at: None,
                delivery_gate: None,
                config: None,
                proposal_apply: None,
            })
            .unwrap();
        handle.record_queued_author_with_command(
            "msg-codex-queued",
            Some("u-alice".into()),
            Some("Alice".into()),
            Some("cmd-codex-driver-queued".into()),
        );
        let queued_err = core
            .doc_host
            .send_queued_now("c-shared", "msg-codex-queued")
            .await
            .unwrap_err();
        assert!(
            matches!(queued_err, EngineError::PermissionDenied(ref msg) if msg == CODEX_SHARED_DRIVER_TOS_REJECTION),
            "expected PermissionDenied with OpenAI ToS message, got {queued_err:?}"
        );
        let _ = handle.doc().take_queued("msg-codex-queued");
        assert!(prompts.lock().unwrap().is_empty());

        // 5. Human-only PostMessage from non-owner Driver is never blocked.
        let driver_post = SessionCommandEntry {
            id: "cmd-codex-driver-post".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "@owner check Codex diff".into(),
                message_id: "msg-codex-driver-post".into(),
                mentions: Vec::new(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 104,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_post)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        assert!(prompts.lock().unwrap().is_empty());

        // 6. Owner Run on consumer Codex passes the gate; while live, non-owner Driver Steer is rejected without queuing.
        let owner_run = SessionCommandEntry {
            id: "cmd-codex-owner-run".into(),
            payload: SessionCommandPayload::Run {
                request: codex_req("Owner Codex run"),
                message_id: "msg-codex-owner-1".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: 105,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .record_local_owner_command(&owner_run.id, now_ms())
            .unwrap();
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &owner_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("owner run should reach Codex harness");
        assert_eq!(prompts.lock().unwrap()[0].0, HarnessId::Codex);

        let driver_steer_live = SessionCommandEntry {
            id: "cmd-codex-driver-steer-live".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver live steer".into(),
                message_id: Some("msg-codex-steer-live".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 106,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_steer_live)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CODEX_SHARED_DRIVER_TOS_REJECTION));
        assert!(handle.doc().read_queue().unwrap().is_empty());

        codex_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 7. PersonalCloud consumer Codex also blocks non-owner Driver Run.
        let mut personal_cloud_share = shared_summary(&core.device_id, false, members.clone());
        personal_cloud_share.host_kind = SessionHostKind::PersonalCloud;
        core.org_sync
            .seed_shares_for_test(vec![personal_cloud_share]);
        let driver_pc_run = SessionCommandEntry {
            id: "cmd-codex-driver-run-personal-cloud".into(),
            payload: SessionCommandPayload::Run {
                request: codex_req("Driver PersonalCloud Codex run"),
                message_id: "msg-codex-driver-pc".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 107,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_pc_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CODEX_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 8. Local Codex with host OPENAI_API_KEY allows non-owner Driver Run & Steer.
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, true, members.clone())]);
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(oauth_home.path().to_path_buf()),
            std::collections::BTreeMap::from([(
                "OPENAI_API_KEY".into(),
                "sk-host-openai-key".into(),
            )]),
        );
        let driver_key_run = SessionCommandEntry {
            id: "cmd-codex-driver-run-openai-env".into(),
            payload: SessionCommandPayload::Run {
                request: codex_req("Driver with host OPENAI_API_KEY"),
                message_id: "msg-codex-driver-key-1".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 108,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_key_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .unwrap();
        codex_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        let driver_key_steer = SessionCommandEntry {
            id: "cmd-codex-driver-steer-openai-env".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver steer with host OPENAI_API_KEY".into(),
                message_id: Some("msg-codex-driver-key-steer".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 109,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_key_steer)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .unwrap();
        codex_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 9. Local Codex with host CODEX_API_KEY allows non-owner Driver Run.
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(oauth_home.path().to_path_buf()),
            std::collections::BTreeMap::from([(
                "CODEX_API_KEY".into(),
                "sk-host-codex-key".into(),
            )]),
        );
        let driver_codex_key_run = SessionCommandEntry {
            id: "cmd-codex-driver-run-codex-env".into(),
            payload: SessionCommandPayload::Run {
                request: codex_req("Driver with host CODEX_API_KEY"),
                message_id: "msg-codex-driver-codex-key".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 110,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_codex_key_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .unwrap();
        codex_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 10. Local Codex with API-key auth.json in $HOME/.codex allows non-owner Driver Run.
        let apikey_home = tempfile::tempdir().unwrap();
        let apikey_codex = apikey_home.path().join(".codex");
        std::fs::create_dir_all(&apikey_codex).unwrap();
        std::fs::write(
            apikey_codex.join("auth.json"),
            r#"{"OPENAI_API_KEY": "sk-codex-auth-json"}"#,
        )
        .unwrap();
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(apikey_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );
        let driver_auth_json_run = SessionCommandEntry {
            id: "cmd-codex-driver-run-auth-json".into(),
            payload: SessionCommandPayload::Run {
                request: codex_req("Driver with auth.json OPENAI_API_KEY"),
                message_id: "msg-codex-driver-auth-json".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 111,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_auth_json_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .unwrap();
        codex_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 11. OrgCloud Codex allows non-owner Driver even with consumer OAuth auth.json.
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(oauth_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );
        let mut org_cloud_share = shared_summary(&core.device_id, false, members);
        org_cloud_share.host_kind = SessionHostKind::OrgCloud;
        core.org_sync.seed_shares_for_test(vec![org_cloud_share]);
        let driver_org_run = SessionCommandEntry {
            id: "cmd-codex-driver-run-org-cloud".into(),
            payload: SessionCommandPayload::Run {
                request: codex_req("Driver on OrgCloud Codex"),
                message_id: "msg-codex-driver-org-cloud".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 112,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_org_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .unwrap();
        codex_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn consumer_claude_code_blocks_non_owner_driver_run_steer_and_queued_but_allows_owner_and_non_consumer_auth() {
        let mut authors = HashMap::new();
        for cmd_id in [
            "cmd-claude-driver-run-local",
            "cmd-claude-driver-run-spoof-env",
            "cmd-claude-driver-steer-idle",
            "cmd-claude-driver-steer-live",
            "cmd-claude-driver-post",
            "cmd-claude-driver-queued",
            "cmd-claude-driver-run-personal-cloud",
            "cmd-claude-driver-run-api-key",
            "cmd-claude-driver-steer-api-key",
            "cmd-claude-driver-run-auth-token",
            "cmd-claude-driver-run-bedrock",
            "cmd-claude-driver-run-vertex",
            "cmd-claude-driver-run-foundry",
            "cmd-claude-driver-run-org-cloud",
        ] {
            authors.insert(
                cmd_id.into(),
                serde_json::json!({
                    "commandId": cmd_id,
                    "authorUserId": "u-alice",
                    "role": "driver",
                    "createdAt": 100
                }),
            );
        }
        let (addr, server) = spawn_author_edge_stub(authors).await;

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::<(HarnessId, String)>::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let claude_gate = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(ConfigurableCaptureHarness {
            id: HarnessId::ClaudeCode,
            prompts: prompts.clone(),
            notify: notify.clone(),
            gate: Some(claude_gate.clone()),
        }));

        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::ClaudeCode,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();

        // Simulate consumer Claude OAuth (both CLAUDE_CODE_OAUTH_TOKEN env and ~/.claude/.credentials.json claudeAiOauth).
        let oauth_home = tempfile::tempdir().unwrap();
        let claude_dir = oauth_home.path().join(".claude");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join(".credentials.json"),
            r#"{"claudeAiOauth": {"accessToken": "sk-ant-oat01-consumer", "refreshToken": "rt"}}"#,
        )
        .unwrap();
        let consumer_env = std::collections::BTreeMap::from([(
            "CLAUDE_CODE_OAUTH_TOKEN".into(),
            "sk-ant-oat01-consumer".into(),
        )]);
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(oauth_home.path().to_path_buf()),
            consumer_env.clone(),
        );

        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat("c-shared", None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        core.workspace
            .set_chat_config(
                "c-shared",
                &cielon_proto::ChatConfig {
                    harness: HarnessId::ClaudeCode,
                    model: Some("model-1".into()),
                    reasoning: None,
                    unrecognized_reasoning: None,
                    unrecognized_sandbox: None,
                    model_options: Default::default(),
                    sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                    access: AccessMode::FullAccess,
                    plan: false,
                },
            )
            .unwrap();
        core.org_sync.register_member_name("u-alice", "Alice");
        core.org_sync.register_member_name("u-owner", "Owner");
        let members = vec![
            ShareMember {
                user_id: "u-owner".into(),
                role: ShareRole::Owner,
                invited_by: "u-owner".into(),
                created_at: 1,
            },
            ShareMember {
                user_id: "u-alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 2,
            },
        ];
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, true, members.clone())]);

        let handle = core.doc_host.open("c-shared").unwrap();

        let claude_req = |prompt: &str| {
            let mut req = dummy_run_req(&cwd, prompt);
            req.harness = Some(HarnessId::ClaudeCode);
            req
        };

        // 1. Non-owner Driver Run on local consumer Claude OAuth thread is rejected.
        let driver_run = SessionCommandEntry {
            id: "cmd-claude-driver-run-local".into(),
            payload: SessionCommandPayload::Run {
                request: claude_req("Driver local Claude run"),
                message_id: "msg-claude-driver-local".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 100,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CLAUDE_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 2. Remote Driver cannot bypass the gate by smuggling ANTHROPIC_API_KEY / Bedrock / Vertex / Foundry in request.env.
        let mut spoofed_req = claude_req("Spoofed Claude env run");
        spoofed_req
            .env
            .insert("ANTHROPIC_API_KEY".into(), "sk-ant-spoofed".into());
        spoofed_req
            .env
            .insert("ANTHROPIC_AUTH_TOKEN".into(), "tok-spoofed".into());
        spoofed_req
            .env
            .insert("CLAUDE_CODE_USE_BEDROCK".into(), "1".into());
        spoofed_req
            .env
            .insert("CLAUDE_CODE_USE_VERTEX".into(), "true".into());
        spoofed_req
            .env
            .insert("CLAUDE_CODE_USE_FOUNDRY".into(), "1".into());
        let driver_spoof_run = SessionCommandEntry {
            id: "cmd-claude-driver-run-spoof-env".into(),
            payload: SessionCommandPayload::Run {
                request: spoofed_req,
                message_id: "msg-claude-driver-spoof".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 101,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_spoof_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CLAUDE_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 3. Non-owner Driver Steer (idle fallback) on consumer Claude Code is rejected.
        let driver_steer_idle = SessionCommandEntry {
            id: "cmd-claude-driver-steer-idle".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver idle steer".into(),
                message_id: Some("msg-claude-steer-idle".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 102,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_steer_idle)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CLAUDE_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 4. Queued Driver message on consumer Claude Code is rejected with PermissionDenied and Anthropic ToS message.
        handle
            .doc()
            .push_queued(&QueuedMessage {
                id: "msg-claude-queued".into(),
                text: "Queued driver prompt".into(),
                attachments: Vec::new(),
                hold_for_turn_end: false,
                issued_by: "remote-driver-dev".into(),
                issued_at: 103,
                edited_at: None,
                delivery_gate: None,
                config: None,
                proposal_apply: None,
            })
            .unwrap();
        handle.record_queued_author_with_command(
            "msg-claude-queued",
            Some("u-alice".into()),
            Some("Alice".into()),
            Some("cmd-claude-driver-queued".into()),
        );
        let queued_err = core
            .doc_host
            .send_queued_now("c-shared", "msg-claude-queued")
            .await
            .unwrap_err();
        assert!(
            matches!(queued_err, EngineError::PermissionDenied(ref msg) if msg == CLAUDE_SHARED_DRIVER_TOS_REJECTION),
            "expected PermissionDenied with Anthropic ToS message, got {queued_err:?}"
        );
        let _ = handle.doc().take_queued("msg-claude-queued");
        assert!(prompts.lock().unwrap().is_empty());

        // 5. Human-only PostMessage from non-owner Driver is never blocked.
        let driver_post = SessionCommandEntry {
            id: "cmd-claude-driver-post".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "@owner check Claude diff".into(),
                message_id: "msg-claude-driver-post".into(),
                mentions: Vec::new(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 104,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_post)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        assert!(prompts.lock().unwrap().is_empty());

        // 6. Owner Run on consumer Claude Code passes the gate; while live, non-owner Driver Steer is rejected without queuing.
        let owner_run = SessionCommandEntry {
            id: "cmd-claude-owner-run".into(),
            payload: SessionCommandPayload::Run {
                request: claude_req("Owner Claude run"),
                message_id: "msg-claude-owner-1".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: 105,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .record_local_owner_command(&owner_run.id, now_ms())
            .unwrap();
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &owner_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("owner run should reach Claude Code harness");
        assert_eq!(prompts.lock().unwrap()[0].0, HarnessId::ClaudeCode);

        let driver_steer_live = SessionCommandEntry {
            id: "cmd-claude-driver-steer-live".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver live steer".into(),
                message_id: Some("msg-claude-steer-live".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 106,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_steer_live)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CLAUDE_SHARED_DRIVER_TOS_REJECTION));
        assert!(handle.doc().read_queue().unwrap().is_empty());

        claude_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 7. PersonalCloud consumer Claude Code also blocks non-owner Driver Run.
        let mut personal_cloud_share = shared_summary(&core.device_id, false, members.clone());
        personal_cloud_share.host_kind = SessionHostKind::PersonalCloud;
        core.org_sync
            .seed_shares_for_test(vec![personal_cloud_share]);
        let driver_pc_run = SessionCommandEntry {
            id: "cmd-claude-driver-run-personal-cloud".into(),
            payload: SessionCommandPayload::Run {
                request: claude_req("Driver PersonalCloud Claude run"),
                message_id: "msg-claude-driver-pc".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 107,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_pc_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert_eq!(reason.as_deref(), Some(CLAUDE_SHARED_DRIVER_TOS_REJECTION));
        assert!(prompts.lock().unwrap().is_empty());

        // 8. Local Claude Code with host ANTHROPIC_API_KEY, ANTHROPIC_AUTH_TOKEN, Bedrock, Vertex, or Foundry allows non-owner Driver.
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, true, members.clone())]);
        let allowed_cases = [
            ("cmd-claude-driver-run-api-key", "msg-claude-api-key", "ANTHROPIC_API_KEY", "sk-ant-host-key"),
            ("cmd-claude-driver-run-auth-token", "msg-claude-auth-tok", "ANTHROPIC_AUTH_TOKEN", "ant-auth-token"),
            ("cmd-claude-driver-run-bedrock", "msg-claude-bedrock", "CLAUDE_CODE_USE_BEDROCK", "1"),
            ("cmd-claude-driver-run-vertex", "msg-claude-vertex", "CLAUDE_CODE_USE_VERTEX", "true"),
            ("cmd-claude-driver-run-foundry", "msg-claude-foundry", "CLAUDE_CODE_USE_FOUNDRY", "1"),
        ];
        for (idx, (cmd_id, msg_id, env_key, env_val)) in allowed_cases.iter().enumerate() {
            core.doc_host.set_provider_auth_test_override(
                None,
                Some(oauth_home.path().to_path_buf()),
                std::collections::BTreeMap::from([((*env_key).into(), (*env_val).into())]),
            );
            let run = SessionCommandEntry {
                id: (*cmd_id).into(),
                payload: SessionCommandPayload::Run {
                    request: claude_req(&format!("Driver with {env_key}")),
                    message_id: (*msg_id).into(),
                },
                issued_by: "remote-driver-dev".into(),
                issued_at: 108 + idx as i64,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: Some("u-alice".into()),
                verified_by_edge: None,
            };
            let (status, _) = core
                .doc_host
                .execute(&core.sessions, &handle, &run)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Applied, "{env_key}={env_val} should allow Driver Run");
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if !prompts.lock().unwrap().is_empty() {
                        break;
                    }
                    notify.notified().await;
                }
            })
            .await
            .unwrap();
            claude_gate.notify_one();
            tokio::time::timeout(Duration::from_secs(5), async {
                while core.sessions.turn_in_flight("c-shared") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            prompts.lock().unwrap().clear();
        }

        // Also verify Driver Steer succeeds with host ANTHROPIC_API_KEY.
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(oauth_home.path().to_path_buf()),
            std::collections::BTreeMap::from([("ANTHROPIC_API_KEY".into(), "sk-ant-host-key".into())]),
        );
        let driver_key_steer = SessionCommandEntry {
            id: "cmd-claude-driver-steer-api-key".into(),
            payload: SessionCommandPayload::Steer {
                prompt: "Driver steer with ANTHROPIC_API_KEY".into(),
                message_id: Some("msg-claude-driver-key-steer".into()),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 120,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_key_steer)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .unwrap();
        claude_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 9. OrgCloud Claude Code allows non-owner Driver even with only CLAUDE_CODE_OAUTH_TOKEN.
        core.doc_host.set_provider_auth_test_override(
            None,
            Some(oauth_home.path().to_path_buf()),
            consumer_env,
        );
        let mut org_cloud_share = shared_summary(&core.device_id, false, members);
        org_cloud_share.host_kind = SessionHostKind::OrgCloud;
        core.org_sync.seed_shares_for_test(vec![org_cloud_share]);
        let driver_org_run = SessionCommandEntry {
            id: "cmd-claude-driver-run-org-cloud".into(),
            payload: SessionCommandPayload::Run {
                request: claude_req("Driver on OrgCloud Claude"),
                message_id: "msg-claude-driver-org-cloud".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 121,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &handle, &driver_org_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .unwrap();
        claude_gate.notify_one();
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("c-shared") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn deleted_and_archived_chat_guards_block_zombies_and_guest_turns() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::<(HarnessId, String)>::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(ConfigurableCaptureHarness {
            id: HarnessId::Mock,
            prompts: prompts.clone(),
            notify: notify.clone(),
            gate: None,
        }));

        let mut authors = HashMap::new();
        authors.insert(
            "cmd-guest-archived-run".into(),
            serde_json::json!({
                "commandId": "cmd-guest-archived-run",
                "authorUserId": "u-guest",
                "role": "driver",
                "commandKind": "run"
            }),
        );
        authors.insert(
            "cmd-guest-archived-post".into(),
            serde_json::json!({
                "commandId": "cmd-guest-archived-post",
                "authorUserId": "u-guest",
                "role": "driver",
                "commandKind": "human_only"
            }),
        );
        let (addr, server) = spawn_author_edge_stub(authors).await;
        let mut edge = EdgeConfig::with_static_token(format!("http://{addr}"), "test-token");
        edge.org_id = Some("org-1".into());

        let core = crate::EngineCore::assemble(
            dir.path(),
            Arc::new(registry),
            HarnessId::Mock,
            Some(edge),
        )
        .unwrap();

        let members = vec![ShareMember {
            user_id: "u-guest".into(),
            role: ShareRole::Driver,
            invited_by: "u-owner".into(),
            created_at: 1,
        }];
        core.workspace
            .create_chat(
                "c-shared",
                None,
                Some(&core.device_id),
                None,
                Some(cwd.clone()),
            )
            .unwrap();
        core.org_sync
            .seed_shares_for_test(vec![shared_summary(&core.device_id, false, members.clone())]);

        let handle = core.doc_host.open_local("c-shared").unwrap();

        // 1. Archiving blocks guest Run and PostMessage commands on the host.
        core.workspace.set_chat_archived("c-shared", true).unwrap();
        let guest_run = SessionCommandEntry {
            id: "cmd-guest-archived-run".into(),
            payload: SessionCommandPayload::Run {
                request: RunRequest {
                    mcp: None,
                    prompt: "Guest prompt on archived chat".into(),
                    harness: Some(HarnessId::Mock),
                    model: None,
                    reasoning: None,
                    model_options: Default::default(),
                    cwd: cwd.clone(),
                    sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                    auto_approve: false,
                    access: AccessMode::FullAccess,
                    plan: false,
                    code_mode: false,
                    zeron_mcp_only: false,
                    attachments: Vec::new(),
                    worktree: None,
                    resume: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                    system_instructions: None,
                    disable_native_subagents: false,
                },
                message_id: "msg-guest-arch-1".into(),
            },
            issued_by: "guest-device".into(),
            issued_at: 100,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-guest".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &guest_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert!(
            reason.as_deref().is_some_and(|r| r.contains("archived")),
            "unexpected reason: {reason:?}"
        );
        assert!(prompts.lock().unwrap().is_empty());

        let guest_post = SessionCommandEntry {
            id: "cmd-guest-archived-post".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "Guest human message on archived chat".into(),
                message_id: "msg-guest-post-1".into(),
                mentions: Vec::new(),
            },
            issued_by: "guest-device".into(),
            issued_at: 101,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-guest".into()),
            verified_by_edge: None,
        };
        let (status, reason) = core
            .doc_host
            .execute(&core.sessions, &handle, &guest_post)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);
        assert!(reason.as_deref().is_some_and(|r| r.contains("archived")));

        // 2. Deleting the chat refuses sync admission, forces is_host == false even with a stale
        //    owned share in org_sync, and rejects both Run and PostMessage in execute().
        core.workspace
            .create_chat(
                "c-deleted",
                None,
                Some(&core.device_id),
                None,
                Some(cwd.clone()),
            )
            .unwrap();
        let del_handle = core.doc_host.open_local("c-deleted").unwrap();
        del_handle
            .write_user_message("m-before-del", "hello", 10)
            .unwrap();
        let snap = del_handle.doc.export_snapshot().unwrap();
        core.doc_host
            .store()
            .save_verified_snapshot_with_cursor(
                "c-deleted",
                &snap,
                1,
                crate::chat2_host::CHAT2_DOC_EPOCH,
            )
            .unwrap();

        let mut stale_share = shared_summary(&core.device_id, false, members);
        stale_share.chat_id = "c-deleted".into();
        stale_share.root_chat_id = "c-deleted".into();
        core.workspace.delete_chat("c-deleted").unwrap();
        core.org_sync.seed_shares_for_test(vec![stale_share]);

        assert!(core.workspace.chat_deleted("c-deleted"));
        assert!(
            !core.doc_host.is_host("c-deleted"),
            "is_host must return false for deleted chats even if org_sync still holds a share"
        );
        assert!(
            core.doc_host
                .prepare_stored_sync_admission("c-deleted", None)
                .unwrap()
                .is_none(),
            "prepare_stored_sync_admission must refuse deleted chats even when a v2 snapshot exists"
        );

        let deleted_run = SessionCommandEntry {
            id: "cmd-del-run".into(),
            payload: SessionCommandPayload::Run {
                request: RunRequest {
                    mcp: None,
                    prompt: "zombie run".into(),
                    harness: Some(HarnessId::Mock),
                    model: None,
                    reasoning: None,
                    model_options: Default::default(),
                    cwd: cwd.clone(),
                    sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                    auto_approve: false,
                    access: AccessMode::FullAccess,
                    plan: false,
                    code_mode: false,
                    zeron_mcp_only: false,
                    attachments: Vec::new(),
                    worktree: None,
                    resume: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                    system_instructions: None,
                    disable_native_subagents: false,
                },
                message_id: "msg-del-run".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: 200,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &del_handle, &deleted_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);

        let deleted_post = SessionCommandEntry {
            id: "cmd-del-post".into(),
            payload: SessionCommandPayload::PostMessage {
                text: "zombie post".into(),
                message_id: "msg-del-post".into(),
                mentions: Vec::new(),
            },
            issued_by: core.device_id.clone(),
            issued_at: 201,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &del_handle, &deleted_post)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Rejected);

        core.shutdown().await;
        server.abort();
    }

    struct MockProviderVaultEnv {
        enabled: Arc<std::sync::Mutex<HashSet<HarnessId>>>,
    }

    #[async_trait::async_trait]
    impl crate::registry::RunEnvironment for MockProviderVaultEnv {
        async fn prepare(
            &self,
            _harness: HarnessId,
            _chat_id: Option<&str>,
            _request: &mut RunRequest,
        ) -> Result<(), String> {
            Ok(())
        }

        async fn has_cloud_vault_credential(&self, harness: HarnessId) -> bool {
            self.enabled.lock().unwrap().contains(&harness)
        }
    }

    #[tokio::test]
    async fn personal_cloud_providers_respect_cloud_vault_api_keys() {
        let mut authors = HashMap::new();
        for cmd_id in [
            "cmd-pc-agy-vault",
            "cmd-pc-codex-vault",
            "cmd-pc-claude-vault",
            "cmd-pc-agy-no-vault",
            "cmd-pc-codex-no-vault",
            "cmd-pc-claude-no-vault",
        ] {
            authors.insert(
                cmd_id.into(),
                serde_json::json!({
                    "commandId": cmd_id,
                    "authorUserId": "u-alice",
                    "role": "driver",
                    "createdAt": 100
                }),
            );
        }
        let (addr, server) = spawn_author_edge_stub(authors).await;
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("device-id"), "cloud-personal-1").unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::<(HarnessId, String)>::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        let enabled = Arc::new(std::sync::Mutex::new(HashSet::from([
            HarnessId::Antigravity,
            HarnessId::Codex,
            HarnessId::ClaudeCode,
        ])));
        registry.set_run_environment(Arc::new(MockProviderVaultEnv {
            enabled: enabled.clone(),
        }));
        for id in [HarnessId::Antigravity, HarnessId::Codex, HarnessId::ClaudeCode] {
            registry.register(Arc::new(ConfigurableCaptureHarness {
                id,
                prompts: prompts.clone(),
                notify: notify.clone(),
                gate: None,
            }));
        }

        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("cloud-personal-1")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Antigravity,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();

        let empty_home = tempfile::tempdir().unwrap();
        core.doc_host.set_provider_auth_test_override(
            Some(empty_home.path().to_path_buf()),
            Some(empty_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );
        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat("c-pc", None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let members = vec![
            ShareMember {
                user_id: "u-owner".into(),
                role: ShareRole::Owner,
                invited_by: "u-owner".into(),
                created_at: 1,
            },
            ShareMember {
                user_id: "u-alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 2,
            },
        ];
        let mut share = shared_summary(&core.device_id, false, members);
        share.chat_id = "c-pc".into();
        share.root_chat_id = "c-pc".into();
        share.host_kind = SessionHostKind::PersonalCloud;
        core.org_sync.seed_shares_for_test(vec![share]);
        let handle = core.doc_host.open("c-pc").unwrap();

        // 1. Fresh PersonalCloud with Vault API keys configured -> allowed on turn 1 before
        //    settings/auth files exist, and owner_driven_reason_for_chat is None on PersonalCloud
        //    while STILL stamped on Local!
        for (harness, expected_local_reason, cmd_id) in [
            (
                HarnessId::Antigravity,
                OWNER_DRIVEN_REASON_ANTIGRAVITY_CONSUMER_OAUTH,
                "cmd-pc-agy-vault",
            ),
            (
                HarnessId::Codex,
                OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH,
                "cmd-pc-codex-vault",
            ),
            (
                HarnessId::ClaudeCode,
                OWNER_DRIVEN_REASON_CLAUDE_CONSUMER_OAUTH,
                "cmd-pc-claude-vault",
            ),
        ] {
            assert_eq!(
                core.doc_host
                    .owner_driven_reason_for_chat("c-pc", SessionHostKind::PersonalCloud, harness)
                    .await,
                None
            );
            assert_eq!(
                core.doc_host
                    .owner_driven_reason_for_chat("c-pc", SessionHostKind::Local, harness)
                    .await,
                Some(expected_local_reason)
            );
            core.workspace
                .set_chat_config(
                    "c-pc",
                    &cielon_proto::ChatConfig {
                        harness,
                        model: Some("model-1".into()),
                        reasoning: None,
                        unrecognized_reasoning: None,
                        unrecognized_sandbox: None,
                        model_options: Default::default(),
                        sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                        access: AccessMode::FullAccess,
                        plan: false,
                    },
                )
                .unwrap();
            let mut req = dummy_run_req(&cwd, "Turn 1 on fresh PersonalCloud");
            req.harness = Some(harness);
            let cmd = SessionCommandEntry {
                id: cmd_id.into(),
                payload: SessionCommandPayload::Run {
                    request: req,
                    message_id: format!("msg-{cmd_id}"),
                },
                issued_by: "remote-driver-dev".into(),
                issued_at: 100,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: Some("u-alice".into()),
                verified_by_edge: None,
            };
            let (status, _) = core
                .doc_host
                .execute(&core.sessions, &handle, &cmd)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Applied, "{harness:?}");
            tokio::time::timeout(Duration::from_secs(5), async {
                while prompts.lock().unwrap().is_empty() {
                    notify.notified().await;
                }
                while core.sessions.turn_in_flight("c-pc") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            prompts.lock().unwrap().clear();
        }

        // 2. PersonalCloud WITHOUT Vault API keys -> fail closed across all three providers!
        enabled.lock().unwrap().clear();
        for (harness, expected_reason, expected_msg, cmd_id) in [
            (
                HarnessId::Antigravity,
                OWNER_DRIVEN_REASON_ANTIGRAVITY_CONSUMER_OAUTH,
                ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION,
                "cmd-pc-agy-no-vault",
            ),
            (
                HarnessId::Codex,
                OWNER_DRIVEN_REASON_CODEX_CONSUMER_OAUTH,
                CODEX_SHARED_DRIVER_TOS_REJECTION,
                "cmd-pc-codex-no-vault",
            ),
            (
                HarnessId::ClaudeCode,
                OWNER_DRIVEN_REASON_CLAUDE_CONSUMER_OAUTH,
                CLAUDE_SHARED_DRIVER_TOS_REJECTION,
                "cmd-pc-claude-no-vault",
            ),
        ] {
            assert_eq!(
                core.doc_host
                    .owner_driven_reason_for_chat("c-pc", SessionHostKind::PersonalCloud, harness)
                    .await,
                Some(expected_reason)
            );
            core.workspace
                .set_chat_config(
                    "c-pc",
                    &cielon_proto::ChatConfig {
                        harness,
                        model: Some("model-1".into()),
                        reasoning: None,
                        unrecognized_reasoning: None,
                        unrecognized_sandbox: None,
                        model_options: Default::default(),
                        sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                        access: AccessMode::FullAccess,
                        plan: false,
                    },
                )
                .unwrap();
            let mut req = dummy_run_req(&cwd, "No vault key");
            req.harness = Some(harness);
            let cmd = SessionCommandEntry {
                id: cmd_id.into(),
                payload: SessionCommandPayload::Run {
                    request: req,
                    message_id: format!("msg-{cmd_id}"),
                },
                issued_by: "remote-driver-dev".into(),
                issued_at: 101,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: Some("u-alice".into()),
                verified_by_edge: None,
            };
            let (status, reason) = core
                .doc_host
                .execute(&core.sessions, &handle, &cmd)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Rejected);
            assert_eq!(reason.as_deref(), Some(expected_msg));
            assert!(prompts.lock().unwrap().is_empty());
        }

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn dispatch_queued_and_run_reject_consumer_oauth_before_consuming_one_turn_grant_and_release_reservation() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let auth_calls = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let auth_calls_srv = auth_calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let calls = auth_calls_srv.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let header_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                    let req_line = header_str.lines().next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let content_len = header_str
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while raw.len() < header_end + content_len {
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    let (status_line, body) = if method == "GET" && path.contains("/command-authors/") {
                        let cmd_id = path.rsplit('/').next().unwrap_or_default();
                        let (uid, role) = if cmd_id.contains("driver") {
                            ("u-driver", "driver")
                        } else {
                            ("u-viewer", "driver")
                        };
                        (
                            "200 OK",
                            serde_json::json!({
                                "author": {
                                    "commandId": cmd_id,
                                    "authorUserId": uid,
                                    "role": role,
                                    "createdAt": 100
                                }
                            })
                            .to_string(),
                        )
                    } else if method == "POST" && path.ends_with("/control-grants/authorize-command") {
                        let req_body: serde_json::Value =
                            serde_json::from_slice(&raw[header_end..header_end + content_len])
                                .unwrap_or_default();
                        let phase = req_body["phase"].as_str().unwrap_or_default().to_owned();
                        calls.lock().unwrap().push(req_body);
                        let resp = if phase == "release" {
                            serde_json::json!({ "allowed": false, "released": true })
                        } else {
                            serde_json::json!({ "allowed": true })
                        };
                        ("200 OK", resp.to_string())
                    } else {
                        ("404 Not Found", "{}".to_string())
                    };
                    let wire = format!(
                        "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(wire.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(HarnessRegistry::new());
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Antigravity,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();

        let consumer_home = tempfile::tempdir().unwrap();
        let cli_dir = consumer_home.path().join("antigravity-cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        std::fs::write(
            cli_dir.join("settings.json"),
            r#"{"auth": {"type": "oauth-personal"}}"#,
        )
        .unwrap();
        core.doc_host.set_provider_auth_test_override(
            Some(consumer_home.path().to_path_buf()),
            Some(consumer_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );

        let cwd = root.path().to_string_lossy().into_owned();
        let chat_id = "c-grant-release";
        core.workspace
            .create_chat(chat_id, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let mut share = shared_summary(
            &core.device_id,
            true,
            vec![
                ShareMember {
                    user_id: "u-owner".into(),
                    role: ShareRole::Owner,
                    invited_by: "u-owner".into(),
                    created_at: 1,
                },
                ShareMember {
                    user_id: "u-viewer".into(),
                    role: ShareRole::Viewer,
                    invited_by: "u-owner".into(),
                    created_at: 2,
                },
                ShareMember {
                    user_id: "u-driver".into(),
                    role: ShareRole::Driver,
                    invited_by: "u-owner".into(),
                    created_at: 3,
                },
            ],
        );
        share.chat_id = chat_id.into();
        share.root_chat_id = chat_id.into();
        core.org_sync.seed_shares_for_test(vec![share]);
        let handle = core.doc_host.open(chat_id).unwrap();

        // Verify Bug 3 across Antigravity, Codex, and Claude Code!
        for (tag, harness, expected_msg) in [
            ("agy", HarnessId::Antigravity, ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION),
            ("codex", HarnessId::Codex, CODEX_SHARED_DRIVER_TOS_REJECTION),
            ("claude", HarnessId::ClaudeCode, CLAUDE_SHARED_DRIVER_TOS_REJECTION),
        ] {
            core.workspace
                .set_chat_config(
                    chat_id,
                    &cielon_proto::ChatConfig {
                        harness,
                        model: Some("model-1".into()),
                        reasoning: None,
                        unrecognized_reasoning: None,
                        unrecognized_sandbox: None,
                        model_options: Default::default(),
                        sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                        access: AccessMode::FullAccess,
                        plan: false,
                    },
                )
                .unwrap();

            // 1. dispatch_queued rejects BEFORE authorize_command_dispatch(phase="dispatch") and sends phase="release".
            let msg_q = format!("msg-q-{tag}");
            let cmd_q = format!("cmd-q-{tag}");
            let q_item = QueuedMessage::new(&msg_q, "queued viewer prompt", "remote-viewer-dev");
            handle.record_queued_author_with_command(
                &msg_q,
                Some("u-viewer".into()),
                Some("Viewer".into()),
                Some(cmd_q.clone()),
            );
            let err = core
                .doc_host
                .dispatch_queued(&handle, &q_item, QueueSend::NextTurn)
                .await
                .unwrap_err();
            assert!(
                matches!(err, EngineError::PermissionDenied(ref m) if m == expected_msg),
                "{tag}: unexpected error: {err:?}"
            );
            {
                let calls = auth_calls.lock().unwrap();
                assert!(
                    calls.iter().all(|c| c["phase"] != "dispatch"),
                    "{tag}: dispatch_queued MUST NOT burn one_turn grant before rejecting: {calls:?}"
                );
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0]["phase"], "release");
                assert_eq!(calls[0]["commandId"], cmd_q);
                assert_eq!(calls[0]["userId"], "u-viewer");
            }
            auth_calls.lock().unwrap().clear();

            // 2. Run from viewer rejects and sends phase="release".
            let mut req = dummy_run_req(&cwd, "viewer run");
            req.harness = Some(harness);
            let cmd_run = format!("cmd-run-{tag}");
            let viewer_run = SessionCommandEntry {
                id: cmd_run.clone(),
                payload: SessionCommandPayload::Run {
                    request: req.clone(),
                    message_id: format!("msg-run-{tag}"),
                },
                issued_by: "remote-viewer-dev".into(),
                issued_at: 101,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: Some("u-viewer".into()),
                verified_by_edge: None,
            };
            let (status, reason) = core
                .doc_host
                .execute(&core.sessions, &handle, &viewer_run)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Rejected);
            assert_eq!(reason.as_deref(), Some(expected_msg));
            {
                let calls = auth_calls.lock().unwrap();
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0]["phase"], "release");
                assert_eq!(calls[0]["commandId"], cmd_run);
            }
            auth_calls.lock().unwrap().clear();

            // 3. Steer from viewer rejects and sends phase="release".
            let cmd_steer = format!("cmd-steer-{tag}");
            let viewer_steer = SessionCommandEntry {
                id: cmd_steer.clone(),
                payload: SessionCommandPayload::Steer {
                    prompt: "viewer steer".into(),
                    message_id: Some(format!("msg-steer-{tag}")),
                },
                issued_by: "remote-viewer-dev".into(),
                issued_at: 102,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: Some("u-viewer".into()),
                verified_by_edge: None,
            };
            let (status, reason) = core
                .doc_host
                .execute(&core.sessions, &handle, &viewer_steer)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Rejected);
            assert_eq!(reason.as_deref(), Some(expected_msg));
            {
                let calls = auth_calls.lock().unwrap();
                assert_eq!(calls.len(), 1);
                assert_eq!(calls[0]["phase"], "release");
                assert_eq!(calls[0]["commandId"], cmd_steer);
            }
            auth_calls.lock().unwrap().clear();

            // 4. Permanent Driver rejection does NOT call phase="release".
            let driver_run = SessionCommandEntry {
                id: format!("cmd-driver-{tag}"),
                payload: SessionCommandPayload::Run {
                    request: req,
                    message_id: format!("msg-driver-{tag}"),
                },
                issued_by: "remote-driver-dev".into(),
                issued_at: 103,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: Some("u-driver".into()),
                verified_by_edge: None,
            };
            let (status, reason) = core
                .doc_host
                .execute(&core.sessions, &handle, &driver_run)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Rejected);
            assert_eq!(reason.as_deref(), Some(expected_msg));
            assert!(auth_calls.lock().unwrap().is_empty());
        }

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn delegated_provider_command_and_wake_preserve_non_owner_origin_but_allow_owner() {
        let mut authors = HashMap::new();
        authors.insert(
            "cmd-alice-nav".into(),
            serde_json::json!({
                "commandId": "cmd-alice-nav",
                "authorUserId": "u-alice",
                "role": "driver",
                "createdAt": 100
            }),
        );
        let (addr, server) = spawn_author_edge_stub(authors).await;

        let root = tempfile::tempdir().unwrap();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::<(HarnessId, String)>::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        for id in [
            HarnessId::Mock,
            HarnessId::Antigravity,
            HarnessId::Codex,
            HarnessId::ClaudeCode,
        ] {
            registry.register(Arc::new(ConfigurableCaptureHarness {
                id,
                prompts: prompts.clone(),
                notify: notify.clone(),
                gate: None,
            }));
        }

        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-owner",
        )
        .unwrap();

        let consumer_home = tempfile::tempdir().unwrap();
        let cli_dir = consumer_home.path().join("antigravity-cli");
        std::fs::create_dir_all(&cli_dir).unwrap();
        std::fs::write(
            cli_dir.join("settings.json"),
            r#"{"auth": {"type": "oauth-personal"}}"#,
        )
        .unwrap();
        core.doc_host.set_provider_auth_test_override(
            Some(consumer_home.path().to_path_buf()),
            Some(consumer_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );

        let cwd = root.path().to_string_lossy().into_owned();
        core.workspace
            .create_chat("nav-root", None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        core.workspace
            .set_chat_config(
                "nav-root",
                &cielon_proto::ChatConfig {
                    harness: HarnessId::Codex,
                    model: Some("mock-1".into()),
                    reasoning: None,
                    unrecognized_reasoning: None,
                    unrecognized_sandbox: None,
                    model_options: Default::default(),
                    sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                    access: AccessMode::FullAccess,
                    plan: false,
                },
            )
            .unwrap();
        for (worker_id, harness) in [
            ("worker-agy", HarnessId::Antigravity),
            ("worker-codex", HarnessId::Codex),
            ("worker-claude", HarnessId::ClaudeCode),
        ] {
            core.workspace
                .create_chat_hosted_with_kind(
                    worker_id,
                    None,
                    Some(&core.device_id),
                    None,
                    Some(cielon_proto::ChatConfig {
                        harness,
                        model: Some("m-1".into()),
                        reasoning: None,
                        unrecognized_reasoning: None,
                        unrecognized_sandbox: None,
                        model_options: Default::default(),
                        sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
                        access: AccessMode::FullAccess,
                        plan: false,
                    }),
                    Some(cwd.clone()),
                    Some("nav-root".into()),
                    Some(cielon_proto::ChildKind::Subagent),
                    cielon_proto::ChatKind::Standard,
                    None,
                )
                .unwrap();
        }

        let mut share = shared_summary(
            &core.device_id,
            true,
            vec![
                ShareMember {
                    user_id: "u-owner".into(),
                    role: ShareRole::Owner,
                    invited_by: "u-owner".into(),
                    created_at: 1,
                },
                ShareMember {
                    user_id: "u-alice".into(),
                    role: ShareRole::Driver,
                    invited_by: "u-owner".into(),
                    created_at: 2,
                },
            ],
        );
        share.chat_id = "nav-root".into();
        share.root_chat_id = "nav-root".into();
        core.org_sync.seed_shares_for_test(vec![share]);

        let nav_handle = core.doc_host.open("nav-root").unwrap();

        // Start the Navigator with a verified key, then remove it before delegation.
        core.doc_host.set_provider_auth_test_override(
            None,
            None,
            std::collections::BTreeMap::from([("OPENAI_API_KEY".into(), "test-key".into())]),
        );
        let alice_nav_run = SessionCommandEntry {
            id: "cmd-alice-nav".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Alice asks navigator to delegate"),
                message_id: "msg-alice-nav".into(),
            },
            issued_by: "remote-driver-dev".into(),
            issued_at: 100,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: Some("u-alice".into()),
            verified_by_edge: None,
        };
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &nav_handle, &alice_nav_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        assert_eq!(
            core.doc_host.last_turn_author("nav-root").as_deref(),
            Some("u-alice")
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("nav-root") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 2. Synthetic deliver_wake MUST preserve Alice as last_turn_author (never reset to owner!).
        assert!(
            core.doc_host
                .deliver_wake("nav-root", "delegated-wake-1", "Child task finished")
                .await
                .unwrap()
        );
        assert_eq!(
            core.doc_host.last_turn_author("nav-root").as_deref(),
            Some("u-alice")
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("nav-root") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        core.doc_host.set_provider_auth_test_override(
            Some(consumer_home.path().to_path_buf()),
            Some(consumer_home.path().to_path_buf()),
            Default::default(),
        );
        // 3. Locally-queued delegated commands on Antigravity, Codex, AND ClaudeCode children
        //    with Alice's origin MUST be rejected even though issued_by == local_device_id!
        let origin = DelegatedOrigin {
            user_id: "u-alice".into(),
            share_chat_id: "nav-root".into(),
        };
        for (worker_id, harness, expected_msg) in [
            ("worker-agy", HarnessId::Antigravity, ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION),
            ("worker-codex", HarnessId::Codex, CODEX_SHARED_DRIVER_TOS_REJECTION),
            ("worker-claude", HarnessId::ClaudeCode, CLAUDE_SHARED_DRIVER_TOS_REJECTION),
        ] {
            let worker_handle = core.doc_host.open(worker_id).unwrap();
            let mut req = dummy_run_req(&cwd, "Delegated task");
            req.harness = Some(harness);
            assert_eq!(
                core.doc_host
                    .provider_delegation_rejection_for_command(
                        worker_id,
                        &SessionCommandPayload::Run {
                            request: req.clone(),
                            message_id: format!("msg-slot-{worker_id}"),
                        },
                        Some(&origin),
                    )
                    .await
                    .as_deref(),
                Some(expected_msg)
            );
            let cmd_id = format!("cmd-local-delegated-{worker_id}");
            lock(&core.doc_host.inner.delegated_command_origins)
                .insert(cmd_id.clone(), origin.clone());
            let local_delegated_entry = SessionCommandEntry {
                id: cmd_id,
                payload: SessionCommandPayload::Run {
                    request: req,
                    message_id: format!("msg-local-delegated-{worker_id}"),
                },
                issued_by: core.device_id.clone(),
                issued_at: 102,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: None,
                verified_by_edge: None,
            };
            let (status, reason) = core
                .doc_host
                .execute(&core.sessions, &worker_handle, &local_delegated_entry)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Rejected);
            assert_eq!(reason.as_deref(), Some(expected_msg));
            assert!(prompts.lock().unwrap().is_empty());
        }

        // 4. Owner runs a turn on nav-root -> last_turn_author updates to u-owner;
        //    previously captured Alice origin STILL rejects, while Owner's own delegated tasks succeed!
        let owner_nav_run = SessionCommandEntry {
            id: "cmd-owner-nav".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "Owner prompts navigator"),
                message_id: "msg-owner-nav".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: 103,
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .record_local_owner_command(&owner_nav_run.id, now_ms())
            .unwrap();
        let (status, _) = core
            .doc_host
            .execute(&core.sessions, &nav_handle, &owner_nav_run)
            .await
            .unwrap();
        assert_eq!(status, SessionCommandStatus::Applied);
        assert_eq!(
            core.doc_host.last_turn_author("nav-root").as_deref(),
            Some("u-owner")
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while core.sessions.turn_in_flight("nav-root") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        assert_eq!(
            core.doc_host.shared_non_owner_origin_for_chat("nav-root"),
            None
        );
        for (worker_id, harness, expected_msg) in [
            ("worker-agy", HarnessId::Antigravity, ANTIGRAVITY_SHARED_DRIVER_TOS_REJECTION),
            ("worker-codex", HarnessId::Codex, CODEX_SHARED_DRIVER_TOS_REJECTION),
            ("worker-claude", HarnessId::ClaudeCode, CLAUDE_SHARED_DRIVER_TOS_REJECTION),
        ] {
            let worker_handle = core.doc_host.open(worker_id).unwrap();
            let mut req = dummy_run_req(&cwd, "Delegated task");
            req.harness = Some(harness);
            // Previously queued Alice wave with explicit origin is STILL rejected even after Owner ran!
            assert_eq!(
                core.doc_host
                    .provider_delegation_rejection_for_command(
                        worker_id,
                        &SessionCommandPayload::Run {
                            request: req.clone(),
                            message_id: format!("msg-stale-alice-{worker_id}"),
                        },
                        Some(&origin),
                    )
                    .await
                    .as_deref(),
                Some(expected_msg)
            );
            // Owner's own new delegated wave has no non-owner origin and SUCCEEDS!
            assert_eq!(
                core.doc_host
                    .provider_delegation_rejection_for_command(
                        worker_id,
                        &SessionCommandPayload::Run {
                            request: req.clone(),
                            message_id: format!("msg-owner-{worker_id}"),
                        },
                        None,
                    )
                    .await,
                None
            );
            let owner_worker_run = SessionCommandEntry {
                id: format!("cmd-owner-{worker_id}"),
                payload: SessionCommandPayload::Run {
                    request: req,
                    message_id: format!("msg-owner-run-{worker_id}"),
                },
                issued_by: core.device_id.clone(),
                issued_at: 104,
                based_on: None,
                expires_at: None,
                status: SessionCommandStatus::Pending,
                resolution: None,
                author_user_id: None,
                verified_by_edge: None,
            };
            let (status, _) = core
                .doc_host
                .execute(&core.sessions, &worker_handle, &owner_worker_run)
                .await
                .unwrap();
            assert_eq!(status, SessionCommandStatus::Applied);
            tokio::time::timeout(Duration::from_secs(5), async {
                while prompts.lock().unwrap().is_empty() {
                    notify.notified().await;
                }
                while core.sessions.turn_in_flight(worker_id) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(prompts.lock().unwrap()[0].0, harness);
            prompts.lock().unwrap().clear();
        }

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn shared_session_rejects_forged_host_issued_by_in_loro_commands_and_queue_while_allowing_local_owner() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_string_lossy().into_owned();
        let prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let notify = Arc::new(tokio::sync::Notify::new());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(PromptCaptureHarness {
            harness: HarnessId::Mock,
            prompts: prompts.clone(),
            notify: notify.clone(),
        }));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            None,
            "org-1",
            "u-owner",
        )
        .unwrap();
        let chat_id = "c-shared-forged-owner";
        core.workspace
            .create_chat(chat_id, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let members = vec![
            ShareMember {
                user_id: "u-owner".into(),
                role: ShareRole::Owner,
                invited_by: "u-owner".into(),
                created_at: 1,
            },
            ShareMember {
                user_id: "u-alice".into(),
                role: ShareRole::Driver,
                invited_by: "u-owner".into(),
                created_at: 2,
            },
        ];
        let mut share = shared_summary(&core.device_id, true, members);
        share.chat_id = chat_id.into();
        share.root_chat_id = chat_id.into();
        core.org_sync.seed_shares_for_test(vec![share]);

        let handle = core.doc_host.open(chat_id).unwrap();

        // 1. Forged SessionCommandEntry (Run) inserted directly into the peer-writable Loro doc
        //    with issued_by == host_device_id, author_user_id == None, non-`peer-` ID.
        let mut forged_req = dummy_run_req("/untrusted/escape", "forged host run");
        forged_req.attachments.push("/etc/passwd".into());
        forged_req.env.insert("PWN".into(), "1".into());
        let forged_run = SessionCommandEntry {
            id: "forged-cmd-run".into(),
            payload: SessionCommandPayload::Run {
                request: forged_req,
                message_id: "msg-forged-run".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: Some(now_ms() + 60_000),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        handle.doc().queue_command(&forged_run).unwrap();
        let (st_run, reason_run) = core
            .doc_host
            .execute(&core.sessions, &handle, &forged_run)
            .await
            .unwrap();
        assert_eq!(st_run, SessionCommandStatus::Rejected);
        assert_eq!(reason_run.as_deref(), Some("unverified command author"));
        assert!(prompts.lock().unwrap().is_empty());

        // 2. Forged RespondInput inserted directly into Loro with issued_by == host_device_id
        //    cannot bypass owner_only_approvals.
        let forged_approval = SessionCommandEntry {
            id: "forged-cmd-approve".into(),
            payload: SessionCommandPayload::RespondInput {
                request_id: "req-owner-only".into(),
                answers: Vec::new(),
            },
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: Some(now_ms() + 60_000),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        handle.doc().queue_command(&forged_approval).unwrap();
        let (st_app, reason_app) = core
            .doc_host
            .execute(&core.sessions, &handle, &forged_approval)
            .await
            .unwrap();
        assert_eq!(st_app, SessionCommandStatus::Rejected);
        assert_eq!(reason_app.as_deref(), Some("unverified command author"));

        // Draining commands from Loro rejects both forged commands and retry_delivery never reissues/launders them.
        core.doc_host.drain_commands(&handle).await;
        core.doc_host.retry_delivery(chat_id).unwrap();
        let cmds_after = handle.doc().read_commands().unwrap();
        assert_eq!(cmds_after.len(), 2, "retry_delivery must not reissue forged commands: {cmds_after:?}");
        for cmd in &cmds_after {
            assert_eq!(cmd.status, SessionCommandStatus::Rejected);
            assert_eq!(cmd.resolution.as_deref(), Some("unverified command author"));
        }
        assert!(prompts.lock().unwrap().is_empty());

        // 3. Forged QueuedMessage inserted directly into Loro with issued_by == host_device_id
        //    (both bare and with spoofed queuedMeta claiming u-owner) is rejected as unverified queued command author.
        let forged_queued = QueuedMessage {
            id: "forged-queued-1".into(),
            text: "Forged queued prompt".into(),
            attachments: vec!["/etc/passwd".into()],
            hold_for_turn_end: false,
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        handle.doc().push_queued(&forged_queued).unwrap();
        let err_bare = core
            .doc_host
            .dispatch_queued(&handle, &forged_queued, QueueSend::NextTurn)
            .await
            .unwrap_err();
        assert!(
            matches!(&err_bare, EngineError::PermissionDenied(msg) if msg == "unverified queued command author"),
            "expected unverified queued command author, got {err_bare:?}"
        );
        let _ = handle.doc().take_queued(&forged_queued.id);

        let forged_queued_meta = QueuedMessage {
            id: "forged-queued-meta".into(),
            text: "Forged queued prompt with spoofed meta".into(),
            attachments: vec![],
            hold_for_turn_end: false,
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        handle.doc().push_queued(&forged_queued_meta).unwrap();
        handle
            .doc()
            .set_queued_meta(&forged_queued_meta.id, Some("u-owner"), Some(&forged_queued_meta.id))
            .unwrap();
        let err_meta = core
            .doc_host
            .dispatch_queued(&handle, &forged_queued_meta, QueueSend::NextTurn)
            .await
            .unwrap_err();
        assert!(
            matches!(&err_meta, EngineError::PermissionDenied(msg) if msg == "unverified queued command author"),
            "spoofed queuedMeta must also reject as unverified queued command author, got {err_meta:?}"
        );
        let _ = handle.doc().take_queued(&forged_queued_meta.id);
        assert!(prompts.lock().unwrap().is_empty());

        // 4. Legitimate local-owner command via DocHost::queue_command still executes cleanly on shared chat!
        let owner_cmd_id = core
            .doc_host
            .queue_command(
                chat_id,
                SessionCommandPayload::Run {
                    request: dummy_run_req(&cwd, "Legit owner command"),
                    message_id: "msg-owner-legit-cmd".into(),
                },
            )
            .unwrap();
        core.doc_host.drain_commands(&handle).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("legitimate local-owner command must execute on shared chat");
        assert!(prompts.lock().unwrap()[0].contains("Legit owner command"));
        let owner_cmd = handle
            .doc()
            .read_commands()
            .unwrap()
            .into_iter()
            .find(|c| c.id == owner_cmd_id)
            .unwrap();
        assert_eq!(owner_cmd.status, SessionCommandStatus::Applied);
        tokio::time::timeout(Duration::from_secs(3), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 5. Legitimate local-owner queued message via DocHost::queue_message still executes cleanly on shared chat!
        let _owner_q_id = core
            .doc_host
            .queue_message(chat_id, "Legit owner queued message", vec![])
            .unwrap();
        core.doc_host.drain_queue(&handle).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !prompts.lock().unwrap().is_empty() {
                    break;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("legitimate local-owner queued message must execute on shared chat");
        assert!(prompts.lock().unwrap()[0].contains("Legit owner queued message"));
        tokio::time::timeout(Duration::from_secs(3), async {
            while core.sessions.turn_in_flight(chat_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        prompts.lock().unwrap().clear();

        // 6. After unshare, forged issued_by == host_device_id in Loro is STILL rejected on formerly shared chat!
        core.org_sync.seed_shares_for_test(vec![]);
        let forged_unshared = SessionCommandEntry {
            id: "forged-cmd-unshared".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "forged after unshare"),
                message_id: "msg-forged-unshared".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: None,
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let (st_unshared, reason_unshared) = core
            .doc_host
            .execute(&core.sessions, &handle, &forged_unshared)
            .await
            .unwrap();
        assert_eq!(st_unshared, SessionCommandStatus::Rejected);
        assert_eq!(reason_unshared.as_deref(), Some("Shared access has ended"));

        let forged_q_unshared = QueuedMessage {
            id: "forged-queued-unshared".into(),
            text: "forged queued after unshare".into(),
            attachments: vec![],
            hold_for_turn_end: false,
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            edited_at: None,
            delivery_gate: None,
            config: None,
            proposal_apply: None,
        };
        let err_q_unshared = core
            .doc_host
            .dispatch_queued(&handle, &forged_q_unshared, QueueSend::NextTurn)
            .await
            .unwrap_err();
        assert!(
            matches!(&err_q_unshared, EngineError::PermissionDenied(msg) if msg == "shared access has ended"),
            "expected shared access has ended, got {err_q_unshared:?}"
        );
        assert!(prompts.lock().unwrap().is_empty());

        core.shutdown().await;
    }

    #[tokio::test]
    async fn ingest_relayed_command_and_drain_clean_up_executing_on_cancellation() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_string_lossy().into_owned();
        let registry = Arc::new(HarnessRegistry::new());
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            None,
            "org-1",
            "u-owner",
        )
        .unwrap();
        let chat_id = "c-relay-cancel";
        core.workspace
            .create_chat(chat_id, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        let handle = core.doc_host.open(chat_id).unwrap();

        // Hold drain_lock so Interrupt commands suspend inside interrupt_and_pause_queue
        // right after ExecutingGuard has inserted entry.id into self.inner.executing.
        let _drain_lock = handle.drain_lock.lock().await;

        let relay_entry = SessionCommandEntry {
            id: "relay-cancel-1".into(),
            payload: SessionCommandPayload::Interrupt {},
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: Some(now_ms() + 60_000),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        let host = core.doc_host.clone();
        let relay_task = tokio::spawn(async move {
            host.ingest_relayed_command(chat_id, relay_entry).await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !lock(&core.doc_host.inner.executing).contains("relay-cancel-1") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("ingest_relayed_command should enter executing state");
        relay_task.abort();
        let _ = relay_task.await;
        assert!(
            !lock(&core.doc_host.inner.executing).contains("relay-cancel-1"),
            "cancelling ingest_relayed_command mid-await must remove entry.id from executing"
        );

        // Verify the same cancel-safety for drain_commands using a Run command
        // suspended in await_earlier_controls behind an in-flight control command.
        // Hold work while seeding Loro so the doc watcher (controls_only) cannot race.
        drop(_drain_lock);
        core.doc_host.hold_work();
        let ctrl_blocker = SessionCommandEntry {
            id: "ctrl-blocker-1".into(),
            payload: SessionCommandPayload::Interrupt {},
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: Some(now_ms() + 60_000),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        core.doc_host
            .inner
            .store
            .mark_processed(&ctrl_blocker.id)
            .unwrap();
        lock(&core.doc_host.inner.executing).insert(ctrl_blocker.id.clone());
        handle.doc().queue_command(&ctrl_blocker).unwrap();

        let drain_entry = SessionCommandEntry {
            id: "drain-cancel-1".into(),
            payload: SessionCommandPayload::Run {
                request: dummy_run_req(&cwd, "cancel mid-drain"),
                message_id: "msg-drain-cancel-1".into(),
            },
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: Some(now_ms() + 60_000),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };
        handle.doc().queue_command(&drain_entry).unwrap();
        tokio::task::yield_now().await;
        assert!(!lock(&core.doc_host.inner.executing).contains("drain-cancel-1"));
        core.doc_host.inner.quiesced.store(false, Ordering::SeqCst);

        let host = core.doc_host.clone();
        let handle_for_drain = handle.clone();
        let drain_task = tokio::spawn(async move {
            host.drain_commands(&handle_for_drain).await;
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !lock(&core.doc_host.inner.executing).contains("drain-cancel-1") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("drain_commands should enter executing state");
        drain_task.abort();
        let _ = drain_task.await;
        assert!(
            !lock(&core.doc_host.inner.executing).contains("drain-cancel-1"),
            "cancelling drain_commands mid-await must remove entry.id from executing"
        );
        lock(&core.doc_host.inner.executing).remove(&ctrl_blocker.id);

        core.shutdown().await;
    }

    #[tokio::test]
    async fn ingest_relayed_command_refuses_when_work_held_or_not_host() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().to_string_lossy().into_owned();
        let registry = Arc::new(HarnessRegistry::new());
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            None,
            "org-1",
            "u-owner",
        )
        .unwrap();
        let local_chat = "c-relay-local";
        let remote_chat = "c-relay-remote";
        core.workspace
            .create_chat(local_chat, None, Some(&core.device_id), None, Some(cwd.clone()))
            .unwrap();
        core.workspace
            .create_chat(remote_chat, None, Some("other-host-device"), None, Some(cwd))
            .unwrap();

        let make_entry = |id: &str| SessionCommandEntry {
            id: id.into(),
            payload: SessionCommandPayload::Interrupt {},
            issued_by: core.device_id.clone(),
            issued_at: now_ms(),
            based_on: None,
            expires_at: Some(now_ms() + 60_000),
            status: SessionCommandStatus::Pending,
            resolution: None,
            author_user_id: None,
            verified_by_edge: None,
        };

        // 1. Work held via hold_work() must refuse before executing or marking processed.
        core.doc_host.hold_work();
        let held_err = core
            .doc_host
            .ingest_relayed_command(local_chat, make_entry("relay-while-held"))
            .await
            .unwrap_err();
        assert!(
            matches!(&held_err, EngineError::Other(msg) if msg.contains("engine work held")),
            "expected engine work held error, got {held_err:?}"
        );
        assert!(!core.doc_host.inner.store.is_processed("relay-while-held").unwrap());
        assert!(!lock(&core.doc_host.inner.executing).contains("relay-while-held"));

        // 2. After lifting quiesce, a non-host device must still refuse relayed commands.
        core.doc_host.lift_quiesce();
        let non_host_err = core
            .doc_host
            .ingest_relayed_command(remote_chat, make_entry("relay-non-host"))
            .await
            .unwrap_err();
        assert!(
            matches!(&non_host_err, EngineError::Other(msg) if msg.contains("not chat host")),
            "expected not chat host error, got {non_host_err:?}"
        );
        assert!(!core.doc_host.inner.store.is_processed("relay-non-host").unwrap());
        assert!(!lock(&core.doc_host.inner.executing).contains("relay-non-host"));

        core.shutdown().await;
    }
}
