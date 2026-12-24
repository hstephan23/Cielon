mod agent_gate;
mod device_stats;
mod navigator;
mod remote_plugins;
pub(crate) mod shared_peer_gate;
mod voice_chat;
mod voice_remote;
use async_trait::async_trait;
use base64::Engine as _;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;
use tokio::sync::watch;

use cielon_doc::{MessagePart, SessionCommandPayload};
use cielon_proto::{
    AgentEvent, ChatConfig, CreateWorktreeOutcome, EngineInfo, HarnessId, HarnessUpdatePolicy,
    ProjectActionDraft, Space, ToolCall, WorkspaceScope,
};
use cielon_rpc::{
    LinkCache, RpcError, RpcReply, RpcService, capability_errors, methods, parse_params,
};

use crate::agent_accounts::AgentAccounts;
use crate::auth::Auth;
use crate::change_requests::CheckoutChangeRequests;
use crate::diff_sync::CheckoutDiffSync;
use crate::doc_host::DocHost;
use crate::project_actions::ProjectActionsStore;
use crate::registry::HarnessRegistry;
use crate::repos::{Repos, session_home_dir};
use crate::sessions::SessionsEngine;
use crate::source_control::{ChangeRequestError, GitHubCli};
use crate::terminals::Terminals;
use crate::uploads::Uploads;
use crate::workspace_host::WorkspaceHost;

const FILE_SEARCH_RPC_TIMEOUT: Duration = Duration::from_secs(6);
const FILE_SEARCH_FEATURED_PATHS: usize = 32;

fn engine_rpc_error(err: crate::EngineError) -> RpcError {
    match err {
        crate::EngineError::PermissionDenied(reason) => RpcError::PermissionDenied(reason),
        other => RpcError::Failed(other.to_string()),
    }
}

fn is_chat_write_method(method: &str) -> bool {
    matches!(
        method,
        methods::QUEUE_COMMAND
            | methods::RELAY_COMMAND
            | methods::QUEUE_MESSAGE
            | methods::UPDATE_QUEUED_MESSAGE
            | methods::BEGIN_QUEUED_MESSAGE_EDIT
            | methods::RENEW_QUEUED_MESSAGE_EDIT
            | methods::FINISH_QUEUED_MESSAGE_EDIT
            | methods::MOVE_QUEUED_MESSAGE
            | methods::REMOVE_QUEUED_MESSAGE
            | methods::SEND_QUEUED_MESSAGE_NOW
            | methods::STEER_QUEUED_MESSAGE_NOW
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatParams {
    chat_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListModelsParams {
    harness: HarnessId,
    #[serde(default)]
    force: bool,
}

fn is_context_changed_error(error: &cielon_harness::HarnessError) -> bool {
    let text = error.to_string();
    text.contains("context changed") || text.contains("credentials changed")
}

async fn list_models_retrying_context_change(
    data_dir: &std::path::Path,
    harness: std::sync::Arc<dyn cielon_harness::Harness>,
    force: bool,
    lease: Option<std::sync::Arc<tokio::sync::OwnedRwLockReadGuard<()>>>,
) -> Result<Vec<cielon_proto::Model>, cielon_harness::HarnessError> {
    let first = crate::model_catalogs::list_with_lease(
        data_dir,
        harness.clone(),
        force,
        lease.clone(),
    )
    .await;
    match first {
        Err(error) if is_context_changed_error(&error) => {
            crate::model_catalogs::list_with_lease(data_dir, harness, force, lease).await
        }
        other => other,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetHarnessEnabledParams {
    harness: HarnessId,
    enabled: bool,
}

async fn update_harness_enabled(
    registry: &HarnessRegistry,
    harness: HarnessId,
    enabled: bool,
) -> Result<(), RpcError> {
    registry
        .set_enabled(harness, enabled)
        .map_err(RpcError::Failed)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HarnessUpdateParams {
    #[serde(default)]
    harness: Option<HarnessId>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DismissHarnessUpdateParams {
    harness: HarnessId,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetHarnessUpdatePolicyParams {
    harness: HarnessId,
    policy: HarnessUpdatePolicy,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueCommandParams {
    chat_id: String,
    command: SessionCommandPayload,
    #[serde(default)]
    transfers: Vec<crate::uploads::AttachmentTransfer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayCommandParams {
    chat_id: String,
    entry: cielon_doc::SessionCommandEntry,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TakeProjectActionSetupParams {
    chat_id: String,
    command_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueMessageParams {
    chat_id: String,
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    hold_for_turn_end: bool,
    #[serde(default)]
    transfers: Vec<crate::uploads::AttachmentTransfer>,
    #[serde(default)]
    config: Option<ChatConfig>,
    #[serde(default)]
    proposal_apply: Option<cielon_proto::QueuedProposalApply>,
    #[serde(default)]
    message_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueuedMessageParams {
    chat_id: String,
    id: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    to_index: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BeginQueuedMessageEditParams {
    chat_id: String,
    id: String,
    editor_device_id: String,
    editor_instance_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenewQueuedMessageEditParams {
    chat_id: String,
    id: String,
    lease_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum FinishQueuedMessageEditAction {
    Commit,
    Cancel,
    Discard,
    ReleaseUnchanged,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinishQueuedMessageEditParams {
    chat_id: String,
    id: String,
    lease_id: String,
    action: FinishQueuedMessageEditAction,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    expected_text_hash: Option<String>,
    #[serde(default)]
    attachments: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoPathParams {
    #[serde(alias = "repo")]
    repo_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckoutChangeRequestParams {
    cwd: String,
    #[serde(default)]
    branch: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchRefParams {
    repo_path: String,
    ref_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateWorktreeParams {
    #[serde(alias = "repo")]
    repo_path: String,
    branch: String,
    #[serde(default)]
    space_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteWorktreeParams {
    #[serde(alias = "repo")]
    repo_path: String,
    #[serde(alias = "path")]
    worktree_path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscardWorkingTreeParams {
    chat_id: String,
    checkout_id: String,
    expected_checksum: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListProjectActionsParams {
    space_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpsertProjectActionParams {
    space_id: String,
    #[serde(default)]
    action_id: Option<String>,
    action: ProjectActionDraft,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteProjectActionParams {
    space_id: String,
    action_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackgroundTaskParams {
    chat_id: String,
    task_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AwaitBackgroundParams {
    chat_id: String,
    task_ids: Vec<String>,
    #[serde(default)]
    waiting: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopWaitingParams {
    chat_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RegisterDelegatedParams {
    chat_id: String,
    child_chat_id: String,
    message_id: String,
    mode: Option<cielon_proto::DelegationMode>,
    completion_wake: Option<cielon_proto::CompletionWake>,
    title: Option<String>,
    #[serde(default)]
    steer: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateDelegatedParams {
    chat_id: String,
    task_id: String,
    action: String,
    status: Option<cielon_proto::DelegatedStatus>,
    #[serde(default)]
    command: Option<cielon_doc::SessionCommandPayload>,
    #[serde(default)]
    mission_task_id: Option<String>,
    #[serde(default)]
    is_reviewer: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoteHandedParams {
    chat_id: String,
    index: usize,
    handed_chat_id: String,
    title: Option<String>,
    #[serde(default)]
    message: bool,
}

#[derive(Debug, Deserialize)]
struct AsyncDelegationParams {
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunProjectActionParams {
    space_id: String,
    chat_id: String,
    action_id: String,
    cols: u16,
    rows: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListFoldersParams {
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileSearchParams {
    query: String,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

fn tool_file_path(call: &ToolCall) -> Option<&str> {
    match call {
        ToolCall::ReadFile { path }
        | ToolCall::WriteFile { path, .. }
        | ToolCall::EditFile { path, .. } => Some(path),
        ToolCall::ApplyPatch { path } | ToolCall::Search { path, .. } => path.as_deref(),
        ToolCall::Exec { .. }
        | ToolCall::Glob { .. }
        | ToolCall::WebFetch { .. }
        | ToolCall::WebSearch { .. }
        | ToolCall::Todo { .. }
        | ToolCall::Mcp { .. }
        | ToolCall::Unknown { .. } => None,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenTerminalParams {
    chat_id: String,
    cols: u16,
    rows: u16,
    #[serde(default)]
    cwd: Option<String>,
}

const CANVAS_TERMINAL_PREFIX: &str = "space-canvas:";

fn chat_image_folder(
    cwd: Option<&str>,
    scratch_root: &std::path::Path,
    home: &std::path::Path,
    data: &[std::path::PathBuf],
) -> Result<std::path::PathBuf, &'static str> {
    let cwd = cwd
        .filter(|cwd| !cielon_proto::projectless::is_home_cwd(cwd))
        .ok_or("the chat has no working folder of its own")?;
    let folder = if cielon_proto::projectless::is_scratch_cwd(cwd) {
        scratch_root.join(cwd.trim().rsplit('/').next().unwrap_or_default())
    } else {
        std::path::PathBuf::from(crate::repos::expand_home(cwd)?)
    };
    if !folder.is_absolute() {
        return Err("the chat's folder is not an absolute path");
    }
    let canonical =
        std::fs::canonicalize(&folder).map_err(|_| "the chat's folder doesn't exist")?;
    let home = std::fs::canonicalize(home).map_err(|_| "this host's home folder is unknown")?;
    if home.starts_with(&canonical)
        || canonical.parent().is_none()
        || data
            .iter()
            .filter_map(|dir| std::fs::canonicalize(dir).ok())
            .any(|dir| dir.starts_with(&canonical))
    {
        return Err("the chat works in the home folder, above it, or around Cielon's data");
    }
    Ok(folder)
}

fn meaningful_cwd(cwd: Option<String>) -> Option<String> {
    cwd.filter(|cwd| {
        let trimmed = cwd.trim();
        !trimmed.is_empty() && trimmed != "~"
    })
}

fn canvas_space_id(chat_id: &str) -> Option<&str> {
    chat_id
        .strip_prefix(CANVAS_TERMINAL_PREFIX)
        .filter(|id| !id.is_empty())
}

fn resolve_open_terminal_cwd(
    explicit: Option<String>,
    chat_cwd: Option<String>,
    space_cwd: Option<String>,
    scratch_root: &std::path::Path,
) -> Result<String, String> {
    let raw = meaningful_cwd(explicit)
        .or_else(|| meaningful_cwd(chat_cwd))
        .or_else(|| meaningful_cwd(space_cwd))
        .unwrap_or_else(|| "~".to_string());
    crate::repos::resolve_chat_cwd(&raw, scratch_root)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunCommandParams {
    command: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    chat_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    background: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommandIdParams {
    id: String,
    #[serde(default)]
    tail: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalIdParams {
    terminal_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeTerminalParams {
    terminal_id: String,
    #[serde(default)]
    after_seq: Option<u64>,
    #[serde(default)]
    host_replies: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteTerminalParams {
    terminal_id: String,
    data: String,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    input_seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResizeTerminalParams {
    terminal_id: String,
    cols: u16,
    rows: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListAgentAccountsParams {
    #[serde(default)]
    force_usage: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentAccountParams {
    harness: HarnessId,
    account_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddAgentApiKeyParams {
    base_url: Option<String>,
    harness: HarnessId,
    provider: String,
    #[serde(alias = "endpointKey")]
    key: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameAgentAccountParams {
    harness: HarnessId,
    account_id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsumeCodexResetCreditParams {
    account_id: String,
    credit_id: String,
    idempotency_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartAgentLoginParams {
    harness: HarnessId,
    #[serde(default)]
    requester_device_id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginIdParams {
    login_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompleteAgentLoginParams {
    login_id: String,
    code: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadChunkParams {
    upload_id: String,
    data: String,
    #[serde(default)]
    seq: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadCommitParams {
    upload_id: String,
    file_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadAttachmentChunkParams {
    path: String,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    chat_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadToolOutputParams {
    chat_id: String,
    tool_id: String,
    #[serde(default)]
    execution_key: Option<String>,
    #[serde(default)]
    offset: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadChatImageChunkParams {
    chat_id: String,
    path: String,
    #[serde(default)]
    offset: u64,
}

const _: () = assert!(cielon_proto::VISUAL_MAX_BYTES == cielon_visual::MAX_SCRIPT_BYTES);
const _: () = assert!(cielon_proto::VISUAL_MAX_ASSETS == cielon_visual::assets::MAX_ASSETS);
const _: () = assert!(cielon_proto::VISUAL_MAX_ASSET_BYTES == cielon_visual::assets::MAX_ASSET_BYTES);
const _: () = assert!(
    cielon_proto::VISUAL_MAX_TOTAL_ASSET_BYTES == cielon_visual::assets::MAX_TOTAL_ASSET_BYTES
);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishVisualParams {
    chat_id: String,
    title: String,
    script: String,
    #[serde(default)]
    assets: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishImageParams {
    chat_id: String,
    name: String,
    data: String,
}

fn no_turn_for_visual() -> RpcError {
    no_turn_for("show_visual")
}

fn no_turn_for(tool: &str) -> RpcError {
    RpcError::Failed(format!(
        "This chat has no running turn on this device; {tool} only works from inside a turn."
    ))
}

fn decode_visual_assets(
    assets: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<(String, Vec<u8>)>, RpcError> {
    use base64::Engine as _;
    use cielon_visual::assets::{MAX_ASSET_BYTES, MAX_ASSETS, MAX_TOTAL_ASSET_BYTES, valid_name};
    if assets.len() > MAX_ASSETS {
        return Err(RpcError::BadParams(format!(
            "a visual takes at most {MAX_ASSETS} assets"
        )));
    }
    let mut total = 0;
    let mut out = Vec::with_capacity(assets.len());
    let mut seen = std::collections::HashSet::new();
    for (name, data) in assets {
        if !valid_name(name) {
            return Err(RpcError::BadParams(format!(
                "asset name '{name}' must be a plain file name"
            )));
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(RpcError::BadParams(format!(
                "asset names must differ by more than case ('{name}')"
            )));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| RpcError::BadParams(format!("asset '{name}' is not base64: {e}")))?;
        total += bytes.len();
        if bytes.len() > MAX_ASSET_BYTES || total > MAX_TOTAL_ASSET_BYTES {
            return Err(RpcError::BadParams(format!(
                "asset '{name}' is too large ({} MB each, {} MB together)",
                MAX_ASSET_BYTES / (1024 * 1024),
                MAX_TOTAL_ASSET_BYTES / (1024 * 1024)
            )));
        }
        out.push((name.clone(), bytes));
    }
    Ok(out)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FetchToolBlobParams {
    blob_ref: String,
}

struct CloudHost {
    device_id: String,
    cwd: Option<String>,
    row_written: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum MutateParams {
    #[serde(rename_all = "camelCase")]
    CreateChat {
        chat_id: String,
        #[serde(default)]
        space_id: Option<String>,
        #[serde(default)]
        device_id: Option<String>,
        #[serde(default)]
        config: Option<ChatConfig>,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        parent_chat_id: Option<String>,
        #[serde(default, deserialize_with = "cielon_proto::lenient_child_kind")]
        child_kind: Option<cielon_proto::ChildKind>,
        #[serde(default)]
        cloud: bool,
        #[serde(default)]
        cloud_reach: Option<cielon_proto::CloudReach>,
        #[serde(default, alias = "scope")]
        cloud_scope: Option<cielon_proto::CloudScope>,
        #[serde(default, deserialize_with = "cielon_proto::lenient_chat_kind")]
        kind: cielon_proto::ChatKind,
        #[serde(default)]
        navigator: Option<cielon_proto::NavigatorConfig>,
        #[serde(default)]
        isolation: Option<cielon_proto::TaskIsolation>,
    },
    #[serde(rename_all = "camelCase")]
    CreateSpace {
        space_id: String,
        device_id: String,
        path: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        git_detected: bool,
        #[serde(default)]
        github_repo: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    RenameSpace {
        space_id: String,
        #[serde(default)]
        name: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    SetSpaceIcon {
        space_id: String,
        #[serde(default)]
        icon: Option<cielon_proto::SpaceIcon>,
    },
    #[serde(rename_all = "camelCase")]
    DeleteSpace { space_id: String },
    #[serde(rename_all = "camelCase")]
    RenameChat { chat_id: String, title: String },
    #[serde(rename_all = "camelCase")]
    SetChatBranch { chat_id: String, branch: String },
    #[serde(rename_all = "camelCase")]
    SetChatCwd { chat_id: String, cwd: String },
    #[serde(rename_all = "camelCase")]
    SetChatActivity {
        chat_id: String,
        #[serde(default)]
        last_message_at: Option<i64>,
        #[serde(default)]
        created_at: Option<i64>,
    },
    #[serde(rename_all = "camelCase")]
    SetChatHost { chat_id: String, device_id: String },
    #[serde(rename_all = "camelCase")]
    SetChatArchived {
        chat_id: String,
        archived: bool,
        #[serde(default)]
        reclaim_worktree_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ChangeSidebarPin {
        change: cielon_proto::SidebarPinChange,
    },
    #[serde(rename_all = "camelCase")]
    SetChatConfig { chat_id: String, config: ChatConfig },
    #[serde(rename_all = "camelCase")]
    SetChatNavigator {
        chat_id: String,
        #[serde(default, deserialize_with = "cielon_proto::lenient_chat_kind")]
        kind: cielon_proto::ChatKind,
        #[serde(default)]
        navigator: Option<cielon_proto::NavigatorConfig>,
    },
    #[serde(rename_all = "camelCase")]
    DeleteChat { chat_id: String },
    #[serde(rename_all = "camelCase")]
    RenameDevice { device_id: String, name: String },
    #[serde(rename_all = "camelCase")]
    RemoveDevice { device_id: String },
    #[serde(rename_all = "camelCase")]
    MarkChatSeen {
        chat_id: String,
        #[serde(default)]
        at: Option<i64>,
    },
    #[serde(rename_all = "camelCase")]
    SetChatSleep {
        chat_id: String,
        #[serde(default)]
        until: Option<i64>,
    },
}

#[derive(Clone)]
pub struct EngineRpc {
    voice: crate::voice::VoiceManager,
    sessions: SessionsEngine,
    doc_host: DocHost,
    workspace: WorkspaceHost,
    registry: std::sync::Arc<HarnessRegistry>,
    repos: Repos,
    workspace_files: crate::WorkspaceFiles,
    terminals: Terminals,
    remote_terminals: crate::remote_terminals::RemoteTerminals,
    commands: crate::commands::Commands,
    project_actions: ProjectActionsStore,
    previews: Option<cielon_preview::PreviewService>,
    change_requests: CheckoutChangeRequests,
    github: GitHubCli,
    diff_sync: CheckoutDiffSync,
    org_sync: crate::org_sync::OrgSync,
    uploads: Uploads,
    agent_accounts: AgentAccounts,
    auth: Option<Auth>,
    links: Option<std::sync::Arc<LinkCache>>,
    updater: Option<cielon_update::Updater>,
    harness_updates: Option<crate::harness_updates::HarnessUpdateCoordinator>,
    local_import: Option<crate::local_import::LocalImporter>,
    credentials: Option<crate::credentials::CredentialBroker>,
    viewport_focus: crate::desktop_notify::ViewportFocus,
    plugins: Option<crate::plugins::Plugins>,
    mcp_servers: Option<std::sync::Arc<crate::mcp_servers::McpServers>>,
    shared_targets: std::sync::Arc<std::sync::Mutex<SharedTargetCache>>,
    provisioned_worktrees: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    pending_auto_writers: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, Vec<(String, std::time::Instant)>>>,
    >,
    engine_info: EngineInfo,
}

#[derive(Default)]
struct SharedTargetCache {
    terminal_chats: std::collections::HashMap<String, String>,
    command_chats: std::collections::HashMap<String, String>,
}

impl SharedTargetCache {
    fn record_terminal(&mut self, terminal_id: &str, chat_id: &str) {
        if self.terminal_chats.len() >= 512 {
            self.terminal_chats.clear();
        }
        self.terminal_chats
            .insert(terminal_id.to_owned(), chat_id.to_owned());
    }

    fn record_command(&mut self, command_id: &str, chat_id: &str) {
        if self.command_chats.len() >= 512 {
            self.command_chats.clear();
        }
        self.command_chats
            .insert(command_id.to_owned(), chat_id.to_owned());
    }
}

impl EngineRpc {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sessions: SessionsEngine,
        doc_host: DocHost,
        workspace: WorkspaceHost,
        registry: std::sync::Arc<HarnessRegistry>,
        repos: Repos,
        workspace_files: crate::WorkspaceFiles,
        terminals: Terminals,
        project_actions: ProjectActionsStore,
        change_requests: CheckoutChangeRequests,
        diff_sync: CheckoutDiffSync,
        uploads: Uploads,
        agent_accounts: AgentAccounts,
        workspace_scope: WorkspaceScope,
    ) -> Self {
        sessions.track_terminal_activity(terminals.clone(), workspace.clone());
        doc_host.set_provider_accounts(agent_accounts.clone());
        let engine_info = EngineInfo {
            device_id: doc_host.device_id().to_string(),
            workspace_scope,
            cursor_sdk_version: Some(cielon_harness::CursorHarness::sdk_version().into()),
            capabilities: {
                let mut capabilities = cielon_proto::capabilities::current();
                if crate::desktop_notify::enabled() {
                    capabilities
                        .push(cielon_proto::capabilities::DESKTOP_NOTIFICATIONS_V1.to_string());
                }
                capabilities
            },
            build: Some(crate::build_id().to_owned()),
        };
        let github = GitHubCli::new().with_store(repos.data_dir());
        let org_sync = doc_host
            .org_sync()
            .unwrap_or_else(crate::org_sync::OrgSync::disabled);
        Self {
            voice: sessions.voice_manager(),
            sessions,
            doc_host,
            workspace,
            registry,
            repos,
            workspace_files,
            terminals,
            remote_terminals: Default::default(),
            commands: Default::default(),
            project_actions,
            previews: None,
            change_requests,
            github,
            diff_sync,
            org_sync,
            uploads,
            agent_accounts,
            auth: None,
            links: None,
            updater: None,
            harness_updates: None,
            local_import: None,
            credentials: None,
            viewport_focus: Default::default(),
            plugins: None,
            mcp_servers: None,
            shared_targets: std::sync::Arc::default(),
            provisioned_worktrees: std::sync::Arc::default(),
            pending_auto_writers: std::sync::Arc::default(),
            engine_info,
        }
    }

    pub fn with_plugins(mut self, plugins: crate::plugins::Plugins) -> Self {
        self.plugins = Some(plugins);
        self
    }

    pub fn with_mcp_servers(
        mut self,
        mcp_servers: std::sync::Arc<crate::mcp_servers::McpServers>,
    ) -> Self {
        self.mcp_servers = Some(mcp_servers);
        self
    }

    pub fn with_previews(mut self, previews: cielon_preview::PreviewService) -> Self {
        self.previews = Some(previews);
        self
    }

    pub fn with_commands(mut self, commands: crate::commands::Commands) -> Self {
        self.commands = commands;
        self
    }

    pub fn with_remote_terminals(
        mut self,
        remote_terminals: crate::remote_terminals::RemoteTerminals,
    ) -> Self {
        self.remote_terminals = remote_terminals;
        self
    }

    pub fn with_auth(mut self, auth: Auth) -> Self {
        self.auth = Some(auth);
        self
    }

    pub fn with_org_sync(mut self, org_sync: crate::org_sync::OrgSync) -> Self {
        self.org_sync = org_sync;
        self
    }

    pub fn with_links(mut self, links: std::sync::Arc<LinkCache>) -> Self {
        self.links = Some(links);
        self
    }

    pub fn with_updater(mut self, updater: cielon_update::Updater) -> Self {
        self.updater = Some(updater);
        self
    }

    pub fn with_viewport_focus(mut self, focus: crate::desktop_notify::ViewportFocus) -> Self {
        self.viewport_focus = focus;
        self
    }

    pub fn with_harness_updates(
        mut self,
        coordinator: crate::harness_updates::HarnessUpdateCoordinator,
    ) -> Self {
        self.harness_updates = Some(coordinator);
        self
    }

    pub fn with_local_import(mut self, importer: crate::local_import::LocalImporter) -> Self {
        self.local_import = Some(importer);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_github(mut self, github: GitHubCli) -> Self {
        self.github = github;
        self
    }

    pub fn with_credentials(mut self, broker: crate::credentials::CredentialBroker) -> Self {
        self.doc_host.set_provider_broker(broker.clone());
        self.credentials = Some(broker);
        self
    }

    fn auth(&self) -> Result<&Auth, RpcError> {
        self.auth
            .as_ref()
            .ok_or_else(|| RpcError::Failed("auth unavailable".into()))
    }

    fn cloud_for(&self, scope: cielon_proto::CloudScope) -> crate::cloud_client::CloudClient {
        use crate::cloud_client::CloudClient;
        if self.engine_info.workspace_scope == WorkspaceScope::Local {
            return CloudClient::unavailable();
        }
        let Some(edge) = self.workspace.edge() else {
            return CloudClient::unavailable();
        };
        let org_id = match &self.auth {
            Some(auth) if auth.workos_enabled() => match auth.state() {
                crate::auth::AuthState::SignedIn {
                    org_id: Some(org_id),
                    ..
                } => org_id,
                _ => return CloudClient::unavailable(),
            },
            _ => self.workspace.org_id().to_string(),
        };
        CloudClient::new(edge.url.clone(), org_id, edge.token.clone()).with_scope(scope)
    }

    fn is_org_cloud_chat(&self, chat_id: &str) -> bool {
        self.workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .is_some_and(|chat| cielon_proto::is_org_cloud_device(&chat.device_id))
            || self.org_sync.share_for(chat_id).is_some_and(|share| {
                share.host_kind == cielon_proto::SessionHostKind::OrgCloud
                    || cielon_proto::is_org_cloud_device(&share.host_device_id)
            })
    }

    fn session_cloud_scope(
        &self,
        params: &serde_json::Value,
    ) -> Result<cielon_proto::CloudScope, RpcError> {
        if params.get("scope").is_some_and(|v| !v.is_null()) {
            return parse_cloud_scope(params);
        }
        if params
            .get("chatId")
            .and_then(|v| v.as_str())
            .is_some_and(|chat_id| self.is_org_cloud_chat(chat_id))
        {
            return Ok(cielon_proto::CloudScope::Org);
        }
        Ok(cielon_proto::CloudScope::Personal)
    }

    fn host_switches_providers(&self, chat_id: &str) -> bool {
        let Some(device_id) = self
            .workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .map(|chat| chat.device_id)
        else {
            return true;
        };
        device_id == self.workspace.device_id()
            || self.workspace.read_devices().is_ok_and(|devices| {
                devices.iter().any(|device| {
                    device.id == device_id
                        && device.supports(cielon_proto::capabilities::PROVIDER_SWITCH_V1)
                })
            })
    }

    fn delete_cloud_machines(&self, chats: Vec<(String, cielon_proto::CloudScope)>) {
        if chats.is_empty() {
            return;
        }
        let personal = self.cloud_for(cielon_proto::CloudScope::Personal);
        let org = self.cloud_for(cielon_proto::CloudScope::Org);
        tokio::spawn(async move {
            for (chat_id, scope) in chats {
                let cloud = match scope {
                    cielon_proto::CloudScope::Personal => &personal,
                    cielon_proto::CloudScope::Org => &org,
                };
                match cloud.delete_session(&chat_id).await {
                    Ok(_) => tracing::info!(chat = %chat_id, "deleted chat's Cloud machine"),
                    Err(err) => {
                        tracing::warn!(chat = %chat_id, error = %err, "Cloud machine not deleted")
                    }
                }
            }
        });
    }

    fn is_cloud_account_device(&self, device_id: &str) -> bool {
        if crate::cloud_accounts::is_cloud_accounts_target(device_id) || device_id == "org-cloud" {
            return true;
        }
        self.workspace.read_devices().is_ok_and(|devices| {
            devices.iter().any(|d| {
                d.id == device_id
                    && d.capabilities
                        .iter()
                        .any(|c| c == cielon_proto::CLOUD_ACCOUNT_CAPABILITY)
            })
        })
    }

    async fn answer_for_cloud(
        &self,
        target: &str,
        method: &str,
        params: &serde_json::Value,
        scope: cielon_proto::CloudScope,
    ) -> Option<Result<RpcReply, RpcError>> {
        let account = self.is_cloud_account_device(target);
        let local = |drop: &[&str]| {
            let mut params = params.clone();
            if let Some(map) = params.as_object_mut() {
                for key in ["targetDeviceId", "scope"].iter().chain(drop) {
                    map.remove(*key);
                }
            }
            params
        };
        match method {
            methods::LIST_HARNESSES => {
                let ready = crate::cloud_accounts::ready_harnesses(&self.cloud_for(scope)).await;
                let descriptors: Vec<_> = self
                    .registry
                    .descriptors()
                    .into_iter()
                    .filter(|d| crate::registry::CLOUD_HARNESS_IDS.contains(&d.id))
                    .map(|mut d| {
                        d.installed = true;
                        d.enabled = Some(ready.as_ref().is_none_or(|ready| ready.contains(&d.id)));
                        d
                    })
                    .collect();
                Some(RpcReply::value(&descriptors))
            }
            methods::LIST_MODELS => {
                let p: ListModelsParams = match parse_params(local(&[])) {
                    Ok(p) => p,
                    Err(e) => return Some(Err(e)),
                };
                if !crate::registry::CLOUD_HARNESS_IDS.contains(&p.harness) {
                    return Some(Err(RpcError::Failed(format!(
                        "{} doesn't run on Cloud",
                        cielon_proto::providers::provider_name(p.harness)
                    ))));
                }
                if let Some(models) = self.cloud_models(p.harness, scope).await {
                    return Some(RpcReply::value(&models));
                }
                let fallback = self
                    .registry
                    .resolve(p.harness)
                    .map(|harness| harness.fallback_models())
                    .unwrap_or_default();
                if !fallback.is_empty() {
                    tracing::info!(harness = p.harness.as_str(),
                        "Cloud models: fallback list until Cloud discovers one");
                    return Some(RpcReply::value(&fallback));
                }
                Some(self.handle(method, local(&[])).await)
            }
            methods::LIST_SKILLS | methods::LIST_COMMANDS if account => Some(
                self.handle(method, local(&["chatId", "spaceId", "path"]))
                    .await,
            ),
            methods::GET_NATIVE_SUBAGENTS
            | methods::SET_NATIVE_SUBAGENTS
            | methods::GET_CODE_MODE
            | methods::SET_CODE_MODE
            | methods::GET_ZERON_MCP_ONLY
            | methods::SET_ZERON_MCP_ONLY
                if !crate::runner::is_cloud_platform() =>
            {
                Some(self.cloud_agent_settings(method, local(&[])))
            }
            _ if account => Some(Err(RpcError::Failed(
                crate::cloud_client::ACCOUNT_DEVICE_HAS_NO_ENGINE.into(),
            ))),
            _ => None,
        }
    }

    fn cloud_agent_settings(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        use crate::registry::{CLOUD_HARNESS_IDS, CodeModeSettings, NativeSubagentSettings, ZeronMcpOnlySettings};
        use cielon_doc::CloudAgentChoice;
        let ws = &self.workspace;
        let can = |supports: fn(HarnessId) -> bool| -> Vec<HarnessId> {
            CLOUD_HARNESS_IDS.iter().copied().filter(|id| supports(*id)).collect()
        };
        let chosen = |of: &[HarnessId], choice: CloudAgentChoice, on: bool| -> Vec<HarnessId> {
            of.iter().copied().filter(|id| ws.cloud_agent_choices(*id).get(choice) == Some(on)).collect()
        };
        let choice = match method {
            methods::GET_NATIVE_SUBAGENTS | methods::SET_NATIVE_SUBAGENTS => CloudAgentChoice::NativeSubagents,
            methods::GET_CODE_MODE | methods::SET_CODE_MODE => CloudAgentChoice::CodeMode,
            _ => CloudAgentChoice::ZeronMcpOnly,
        };
        let supports: fn(HarnessId) -> bool = match choice {
            CloudAgentChoice::NativeSubagents => cielon_harness::switches_native_subagents,
            CloudAgentChoice::CodeMode => cielon_harness::supports_code_mode,
            CloudAgentChoice::ZeronMcpOnly => cielon_harness::supports_zeron_mcp_only,
        };
        let agents = can(supports);
        if matches!(method, methods::SET_NATIVE_SUBAGENTS | methods::SET_CODE_MODE | methods::SET_ZERON_MCP_ONLY) {
            if !cielon_rpc::caller().is_local() {
                return Err(RpcError::Failed(format!(
                    "{method}: how agents run on Cloud is changed in Cielon's own window"
                )));
            }
            let p: SetHarnessEnabledParams = parse_params(params)?;
            if !agents.contains(&p.harness) {
                return Err(RpcError::Failed(format!(
                    "{} can't change that on Cloud",
                    cielon_proto::providers::provider_name(p.harness)
                )));
            }
            ws.set_cloud_agent_choice(p.harness, choice, p.enabled);
        }
        match choice {
            CloudAgentChoice::NativeSubagents => RpcReply::value(&NativeSubagentSettings {
                off: chosen(&agents, choice, false),
                switchable: agents,
            }),
            CloudAgentChoice::CodeMode => RpcReply::value(&CodeModeSettings {
                enabled: chosen(&agents, choice, true),
                supported: agents,
            }),
            CloudAgentChoice::ZeronMcpOnly => RpcReply::value(&ZeronMcpOnlySettings {
                on: chosen(&agents, choice, true),
                supported: agents,
            }),
        }
    }

    async fn cloud_models(
        &self,
        harness: HarnessId,
        scope: cielon_proto::CloudScope,
    ) -> Option<Vec<cielon_proto::Model>> {
        let key = serde_json::to_value(harness).ok()?.as_str()?.to_owned();
        let file = match scope {
            cielon_proto::CloudScope::Personal => "cloud-models.json",
            cielon_proto::CloudScope::Org => "cloud-org-models.json",
        };
        let path = self.repos.data_dir().join(file);
        let cloud = self.cloud_for(scope);
        let (listed, accounts) = tokio::join!(
            cloud.models(),
            crate::cloud_accounts::active_accounts(&cloud, harness)
        );
        let listed = match listed {
            Ok(listed) => {
                if let Ok(bytes) = serde_json::to_vec(&listed) {
                    if let Err(error) = std::fs::write(&path, bytes) {
                        tracing::warn!(%error, "Could not keep Cloud's models");
                    }
                }
                listed
            }
            Err(error) => {
                tracing::debug!(%error, "Cloud's models: the last list kept");
                let bytes = std::fs::read(&path).ok()?;
                serde_json::from_slice::<crate::cloud_client::CloudModelLists>(&bytes).ok()?
            }
        };
        let models = crate::cloud_client::cloud_models(listed.for_harness(&key, accounts.as_deref())?);
        (!models.is_empty()).then_some(models)
    }

    async fn cloud_branches(&self, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            repo: String,
            #[serde(default)]
            default_branch: Option<String>,
            #[serde(default)]
            scope: cielon_proto::CloudScope,
        }
        let p: P = parse_params(params)?;
        reject_peer_for_org(p.scope)?;
        let mut names = self
            .cloud_for(p.scope)
            .github_branches(&p.repo)
            .await
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        if let Some(default) = &p.default_branch {
            names.sort_by_key(|name| name != default);
            if !names.contains(default) {
                names.insert(0, default.clone());
            }
        }
        let refs: Vec<cielon_proto::RepoRef> = names
            .into_iter()
            .map(|name| cielon_proto::RepoRef {
                current: p.default_branch.as_deref() == Some(name.as_str()),
                name,
                worktree_path: None,
            })
            .collect();
        RpcReply::value(&refs)
    }

    async fn cloud_chat_host(
        &self,
        chat_id: &str,
        space_id: Option<&str>,
        device_id: Option<&str>,
        parent_chat_id: Option<&str>,
        child_kind: Option<cielon_proto::ChildKind>,
        branch: Option<&str>,
        cloud: bool,
        reach: Option<cielon_proto::CloudReach>,
        cloud_scope: cielon_proto::CloudScope,
        config: Option<&ChatConfig>,
    ) -> Result<Option<CloudHost>, RpcError> {
        let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
        let on_cloud = |device_id: &str| cielon_proto::is_cloud_device(device_id, "");
        let elsewhere = |parent: &str| {
            matches!(cielon_rpc::caller(), cielon_rpc::Caller::Agent { .. })
                && device_id.is_some_and(|device| !device.is_empty() && device != parent)
        };
        if !cloud
            && let Some(parent) = parent_chat_id
            && let Some(parent) = self.workspace.chat(parent).map_err(failed)?
            && on_cloud(&parent.device_id)
            && !elsewhere(&parent.device_id)
        {
            return Ok(Some(CloudHost {
                device_id: parent.device_id,
                cwd: parent.cwd,
                row_written: false,
            }));
        }
        if !cloud {
            return Ok(None);
        }
        if let Some(existing) = self.workspace.chat(chat_id).map_err(failed)?
            && on_cloud(&existing.device_id)
        {
            return Ok(Some(CloudHost {
                device_id: existing.device_id,
                cwd: existing.cwd,
                row_written: crate::runner::session().is_some(),
            }));
        }
        if let Some(session) = crate::runner::session() {
            let parent = parent_chat_id.ok_or_else(|| {
                RpcError::Failed(
                    "A Cloud machine starts Cloud chats only as children of its chat.".into(),
                )
            })?;
            if parent != session.chat_id {
                return Err(RpcError::Failed(
                    "A Cloud machine starts Cloud chats only as children of the chat it runs."
                        .into(),
                ));
            }
            let runner_scope = if cielon_proto::is_org_cloud_device(self.doc_host.device_id()) {
                cielon_proto::CloudScope::Org
            } else {
                cloud_scope
            };
            let started = self
                .cloud_for(runner_scope)
                .create_child_session(chat_id, parent, branch, config, child_kind)
                .await
                .map_err(|e| RpcError::Failed(format!("Couldn't start a Cloud session: {e}")))?;
            self.await_chat_row(chat_id).await?;
            return Ok(Some(CloudHost {
                device_id: started.device_id,
                cwd: started.path,
                row_written: true,
            }));
        }
        let space_id =
            space_id.ok_or_else(|| RpcError::Failed("Cloud sessions run in a project.".into()))?;
        let space = self
            .workspace
            .space(space_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed("That project no longer exists.".into()))?;
        let full_name = space.github_repo.ok_or_else(|| {
            RpcError::Failed("This project has no GitHub repository for Cloud to clone.".into())
        })?;
        let cloud_client = self.cloud_for(cloud_scope);
        let repo = cloud_client
            .github_repo_cached(&full_name)
            .await
            .map_err(failed)?
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "Cloud can't reach {full_name} — install the Cielon GitHub App on it in Settings → Cloud."
                ))
            })?;
        let session = cloud_client
            .create_session(chat_id, space_id, &repo, branch, reach)
            .await
            .map_err(|e| RpcError::Failed(format!("Couldn't start a Cloud session: {e}")))?;
        Ok(Some(CloudHost {
            device_id: session.device_id,
            cwd: session.path,
            row_written: false,
        }))
    }

    async fn await_chat_row(&self, chat_id: &str) -> Result<(), RpcError> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if self.workspace.chat(chat_id).ok().flatten().is_some() {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(RpcError::Failed(
                    "The Cloud session started, but its chat hasn't synced here yet; try again shortly.".into(),
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    async fn fork_chat(
        &self,
        p: cielon_proto::ForkChatParams,
    ) -> Result<RpcReply, RpcError> {
        fn failed(error: impl std::fmt::Display) -> RpcError {
            RpcError::Failed(error.to_string())
        }
        let source_chat_id = p.source_chat_id.trim();
        if source_chat_id.is_empty() {
            return Err(RpcError::BadParams("sourceChatId is required".into()));
        }
        let clean_at_message_id = p
            .at_message_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let source_chat = self.workspace.chat(source_chat_id).map_err(failed)?;
        let source_share = self.org_sync.share_for(source_chat_id);
        if source_chat.is_none() && source_share.is_none() {
            return Err(RpcError::Failed(format!(
                "Source chat not found: {source_chat_id}"
            )));
        }

        let source_handle = self.doc_host.open_async(source_chat_id).await.map_err(failed)?;
        let mut all_entries = source_handle.doc().read_entries().map_err(failed)?;
        let remote_backed = source_chat
            .as_ref()
            .is_none_or(|c| c.device_id != self.doc_host.device_id())
            || source_share
                .as_ref()
                .is_some_and(|s| s.host_device_id != self.doc_host.device_id());
        if all_entries.is_empty() && remote_backed && self.org_sync.has_edge() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    all_entries = source_handle.doc().read_entries().unwrap_or_default();
                    if !all_entries.is_empty()
                        || source_handle.is_chat2_caught_up()
                        || source_handle.chat2_connection_state().0
                            == cielon_proto::SubscriptionState::Failed
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await;
            all_entries = source_handle.doc().read_entries().map_err(failed)?;
        }
        let sliced = if let Some(ref at_id) = clean_at_message_id {
            let Some(idx) = all_entries.iter().position(|e| e.id == *at_id) else {
                return Err(RpcError::BadParams(format!(
                    "Message {at_id} not found in source chat {source_chat_id}"
                )));
            };
            &all_entries[..=idx]
        } else {
            &all_entries[..]
        };
        let copied_messages = sliced.len();

        let source_title = source_chat
            .as_ref()
            .and_then(|c| c.title.as_deref())
            .or_else(|| source_share.as_ref().map(|s| s.title.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled chat")
            .to_string();
        let source_space_id = source_chat
            .as_ref()
            .and_then(|c| c.space_id.clone())
            .or_else(|| source_share.as_ref().and_then(|s| s.space_id.clone()));
        let source_config = source_chat.as_ref().and_then(|c| c.config.clone());

        let new_chat_id = uuid::Uuid::new_v4().to_string();
        let (device_id, cwd, branch, checkout_id, target_space_id) = match p.target {
            cielon_proto::ForkTarget::LocalSpace {
                space_id,
                branch,
                create_worktree,
            } => {
                let space = self
                    .workspace
                    .space(&space_id)
                    .map_err(failed)?
                    .ok_or_else(|| {
                        RpcError::BadParams(format!("Project not found: {space_id}"))
                    })?;
                if space.device_id != self.doc_host.device_id() {
                    return Err(RpcError::Failed(
                        "Target project belongs to another device".into(),
                    ));
                }
                let clean_branch = branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if create_worktree {
                    let base = match clean_branch {
                        Some(b) => b,
                        None => self
                            .repos
                            .current_branch(std::path::Path::new(&space.path))
                            .await
                            .unwrap_or_else(|_| "HEAD".to_string()),
                    };
                    let wt = self
                        .repos
                        .create_worktree(std::path::Path::new(&space.path), &base)
                        .await
                        .map_err(failed)?;
                    (
                        self.doc_host.device_id().to_string(),
                        Some(wt.path),
                        Some(wt.branch),
                        wt.checkout_id,
                        Some(space.id),
                    )
                } else {
                    let actual_branch = self
                        .repos
                        .current_branch(std::path::Path::new(&space.path))
                        .await
                        .ok()
                        .map(|b| b.trim().to_string())
                        .filter(|b| !b.is_empty());
                    if let Some(req) = clean_branch
                        && actual_branch.as_deref() != Some(req.as_str())
                    {
                        let actual_display = actual_branch.as_deref().unwrap_or("(no branch)");
                        return Err(RpcError::BadParams(format!(
                            "Target checkout is currently on branch '{}', not '{}'. Enable createWorktree or omit branch to fork on the active checkout.",
                            actual_display, req
                        )));
                    }
                    (
                        self.doc_host.device_id().to_string(),
                        Some(space.path),
                        actual_branch,
                        space.checkout_id,
                        Some(space.id),
                    )
                }
            }
            cielon_proto::ForkTarget::Cloud {
                repo_url,
                branch,
                scope,
            } => {
                reject_peer_for_org(scope)?;
                let clean_branch = branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let source_space = source_space_id
                    .as_deref()
                    .and_then(|id| self.workspace.space(id).ok().flatten());
                let full_name = if let Some(raw) = repo_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parse_github_full_name(raw).ok_or_else(|| {
                        RpcError::BadParams(
                            "Enter a GitHub repo as owner/repo or https://github.com/owner/repo"
                                .into(),
                        )
                    })?
                } else if let Some(repo) = source_space
                    .as_ref()
                    .and_then(|s| s.github_repo.clone())
                    .or_else(|| source_share.as_ref().and_then(|s| s.github_repo.clone()))
                {
                    repo
                } else {
                    return Err(RpcError::Failed(
                        "This Cloud fork requires a GitHub repository.".into(),
                    ));
                };

                let matching_space_id = if source_space.as_ref().is_some_and(|s| {
                    s.github_repo
                        .as_deref()
                        .is_some_and(|g| g.eq_ignore_ascii_case(&full_name))
                }) {
                    source_space_id.clone()
                } else {
                    self.workspace
                        .read_spaces()
                        .ok()
                        .and_then(|spaces| {
                            spaces
                                .into_iter()
                                .find(|s| {
                                    s.github_repo
                                        .as_deref()
                                        .is_some_and(|g| g.eq_ignore_ascii_case(&full_name))
                                })
                                .map(|s| s.id)
                        })
                };
                let cloud_space_id = matching_space_id
                    .clone()
                    .or_else(|| source_space_id.clone())
                    .unwrap_or_else(|| format!("fork:{new_chat_id}"));
                let cloud_client = self.cloud_for(scope);
                let repo = cloud_client
                    .github_repo_cached(&full_name)
                    .await
                    .map_err(failed)?
                    .ok_or_else(|| {
                        RpcError::Failed(format!(
                            "Cloud can't reach {full_name} — install the Cielon GitHub App on it in Settings → Cloud."
                        ))
                    })?;
                let session = cloud_client
                    .create_session(
                        &new_chat_id,
                        &cloud_space_id,
                        &repo,
                        clean_branch.as_deref(),
                        None,
                    )
                    .await
                    .map_err(|e| {
                        RpcError::Failed(format!("Couldn't start a Cloud session: {e}"))
                    })?;
                let persisted_space = if !session.space_id.is_empty()
                    && self
                        .workspace
                        .space(&session.space_id)
                        .ok()
                        .flatten()
                        .is_some()
                {
                    Some(session.space_id)
                } else {
                    matching_space_id.or_else(|| source_space_id.clone())
                };
                (
                    session.device_id,
                    session.path,
                    clean_branch.or(Some(repo.default_branch)),
                    None,
                    persisted_space,
                )
            }
        };

        let now = chrono::Utc::now();
        let title = p
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Fork: {source_title}"));
        let last_message_preview = sliced
            .iter()
            .rev()
            .filter(|entry| entry.role != cielon_doc::MessageRole::System)
            .find_map(|entry| {
                let text = entry_text_excerpt(entry, 120);
                (!text.is_empty()).then_some(text)
            });
        let last_message_at = sliced
            .last()
            .and_then(|entry| chrono::DateTime::<chrono::Utc>::from_timestamp_millis(entry.created_at))
            .or(Some(now));

        let chat = cielon_proto::Chat {
            id: new_chat_id.clone(),
            device_id: device_id.clone(),
            title: Some(title),
            archived: false,
            cwd,
            branch,
            checkout_id,
            source_context: None,
            config: source_config,
            last_message_preview,
            last_message_at,
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: target_space_id,
            last_seen_at: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            api_usage: None,
            kind: Default::default(),
            navigator: None,
            sleep: None,
        };

        let source_room_head = source_handle.chat2_room_head_seq();
        let source_branch = source_chat
            .as_ref()
            .and_then(|c| c.branch.clone())
            .or_else(|| source_share.as_ref().and_then(|s| s.branch.clone()));
        let origin = cielon_proto::ForkOrigin {
            source_chat_id: source_chat_id.to_string(),
            at_message_id: clean_at_message_id.clone(),
            forked_at_ms: now.timestamp_millis(),
            forked_by_user_id: self.org_sync.current_user_id(),
            base_head_seq: (source_room_head > 0).then_some(source_room_head),
            base_branch: source_branch,
        };
        let summary = build_fork_handoff_summary(
            &source_title,
            clean_at_message_id.as_deref(),
            sliced,
        );

        let target_handle = self.doc_host.open_async(&new_chat_id).await.map_err(failed)?;
        target_handle.doc().set_forked_from(&origin).map_err(failed)?;
        target_handle
            .doc()
            .set_fork_handoff_summary(&summary)
            .map_err(failed)?;
        for entry in sanitize_forked_entries(sliced) {
            target_handle.doc().push_message(&entry).map_err(failed)?;
        }
        let marker_id = format!("fork:{new_chat_id}");
        target_handle
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: marker_id.clone(),
                role: cielon_doc::MessageRole::System,
                parts: vec![cielon_doc::MessagePart::Fork {
                    id: marker_id,
                    source_chat_id: source_chat_id.to_string(),
                    source_title,
                }],
                created_at: origin.forked_at_ms,
                device_id,
                status: Some(cielon_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            })
            .map_err(failed)?;

        // Forked chats always start fresh & private: never copy harness_session_id or call register_share_child.
        self.doc_host.persist_fork(&target_handle).map_err(failed)?;
        self.workspace.import_chat_row(&chat).map_err(failed)?;

        RpcReply::value(&cielon_proto::ForkChatResult {
            chat_id: new_chat_id,
            chat,
            forked_from: origin,
            copied_messages,
        })
    }

    fn updater(&self) -> Result<&cielon_update::Updater, RpcError> {
        self.updater
            .as_ref()
            .ok_or_else(|| RpcError::Failed("updates unavailable".into()))
    }

    fn harness_updates(
        &self,
    ) -> Result<&crate::harness_updates::HarnessUpdateCoordinator, RpcError> {
        self.harness_updates
            .as_ref()
            .ok_or_else(|| RpcError::Failed("agent updates unavailable".into()))
    }

    fn local_importer(&self) -> Result<&crate::local_import::LocalImporter, RpcError> {
        self.local_import
            .as_ref()
            .ok_or_else(|| RpcError::Failed("local import requires a synced workspace".into()))
    }

    fn local_project_action_space(&self, space_id: &str) -> Result<Space, RpcError> {
        let space = self
            .workspace
            .space(space_id)
            .map_err(|err| RpcError::Failed(err.to_string()))?
            .ok_or_else(|| RpcError::Failed("Project space not found".into()))?;
        if space.device_id != self.doc_host.device_id() {
            return Err(RpcError::Failed(
                "Project space belongs to another device".into(),
            ));
        }
        Ok(space)
    }

    async fn file_search_root(&self, p: &FileSearchParams) -> Result<std::path::PathBuf, RpcError> {
        let target = cielon_proto::WorkspaceTarget {
            chat_id: p.chat_id.clone(),
            space_id: p.space_id.clone(),
            checkout_path: p.path.clone(),
        };
        self.workspace_files
            .resolve_target(&target)
            .await
            .map(|workspace| workspace.root)
            .map_err(Into::into)
    }

    async fn catalog_root(&self, p: &FileSearchParams) -> Result<std::path::PathBuf, RpcError> {
        if p.space_id.is_none() && p.path.is_none() {
            let Some(chat_id) = &p.chat_id else {
                return session_home_dir().map_err(|error| RpcError::Failed(error.to_string()));
            };
            let chat = self
                .workspace
                .chat(chat_id)
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .ok_or_else(|| RpcError::BadParams("chat not found".into()))?;
            if chat.device_id != self.doc_host.device_id() {
                return Err(RpcError::BadParams("chat belongs to another device".into()));
            }
            if chat.space_id.is_none() {
                let cwd = chat.cwd.as_deref().unwrap_or("~");
                return crate::repos::resolve_chat_cwd(cwd, &self.repos.scratch_root())
                    .map(std::path::PathBuf::from)
                    .map_err(RpcError::Failed);
            }
        }
        self.file_search_root(p).await
    }

    fn chat_image_root(&self, chat_id: &str) -> Result<std::path::PathBuf, RpcError> {
        let refused = |why: &str| RpcError::BadParams(why.into());
        let chat = self
            .workspace
            .chat(chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| refused("chat not found"))?;
        if chat.device_id != self.doc_host.device_id() {
            return Err(refused("chat belongs to another device"));
        }
        let home = session_home_dir().map_err(refused)?;
        let data = [
            self.repos.data_dir().to_path_buf(),
            self.uploads.dir().to_path_buf(),
            self.repos.scratch_root(),
        ];
        chat_image_folder(
            chat.cwd.as_deref(),
            &self.repos.scratch_root(),
            &home,
            &data,
        )
        .map_err(refused)
    }

    async fn change_request_root(&self, cwd: &str) -> Result<std::path::PathBuf, RpcError> {
        let requested = std::path::PathBuf::from(cwd);
        let unknown = || RpcError::BadParams("cwd is not a known checkout on this device".into());
        let local_device = self.doc_host.device_id();
        let mut chats_rx = self.workspace.watch_chats();
        let mut spaces_rx = self.workspace.watch_spaces();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            let chats = chats_rx.borrow_and_update().clone();
            if chats.iter().any(|chat| {
                chat.device_id == local_device
                    && (chat.cwd.as_deref().map(std::path::Path::new) == Some(requested.as_path())
                        || chat.source_context.as_ref().is_some_and(|source| {
                            std::path::Path::new(&source.repo_root) == requested.as_path()
                        }))
            }) {
                return if crate::repos::Repos::path_exists(&requested).await {
                    Ok(requested)
                } else {
                    Err(unknown())
                };
            }

            let spaces = spaces_rx.borrow_and_update().clone();
            for space in spaces
                .iter()
                .filter(|space| space.device_id == local_device)
            {
                let space_path = std::path::Path::new(&space.path);
                if !space.git_detected {
                    if let Some(folder) = self.repos.same_folder(space_path, &requested).await {
                        return Ok(folder);
                    }
                    continue;
                }
                if let Some(checkout) = self.repos.workspace_checkout(space_path, &requested).await
                {
                    return Ok(checkout);
                }
            }

            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::select! {
                _ = chats_rx.changed() => {}
                _ = spaces_rx.changed() => {}
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        Err(unknown())
    }

    async fn featured_file_paths(&self, chat_id: &str) -> Vec<String> {
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(handle) = self.doc_host.open_async(chat_id).await
            && let Ok(entries) = handle.doc().read_entries()
        {
            for entry in entries.into_iter().rev() {
                for part in entry.parts.into_iter().rev() {
                    if let MessagePart::Tool { call, .. } = part
                        && let Some(path) = tool_file_path(&call)
                        && !path.trim().is_empty()
                        && seen.insert(path.to_string())
                    {
                        paths.push(path.to_string());
                        if paths.len() == FILE_SEARCH_FEATURED_PATHS {
                            break;
                        }
                    }
                }
                if paths.len() == FILE_SEARCH_FEATURED_PATHS {
                    break;
                }
            }
        }

        if let Ok(Some(chat)) = self.workspace.chat(chat_id) {
            let diffs = self.diff_sync.watch_diffs().borrow().clone();
            let diff = chat
                .checkout_id
                .as_deref()
                .and_then(|id| diffs.iter().find(|diff| diff.checkout_id == id))
                .or_else(|| {
                    chat.cwd
                        .as_deref()
                        .and_then(|cwd| diffs.iter().find(|diff| diff.cwd == cwd))
                });
            if let Some(diff) = diff {
                for file in &diff.files {
                    if paths.len() == FILE_SEARCH_FEATURED_PATHS {
                        break;
                    }
                    if seen.insert(file.path.clone()) {
                        paths.push(file.path.clone());
                    }
                }
            }
        }
        paths
    }

    async fn forward_agent_login(
        &self,
        target: &str,
        method: &str,
        mut params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        use cielon_proto::{AgentLoginPoll, AgentLoginStart, AgentLoginStatus};
        let login_id = params
            .get("loginId")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if method == methods::START_AGENT_LOGIN
            && let Some(object) = params.as_object_mut()
        {
            object.insert(
                "requesterDeviceId".into(),
                serde_json::json!(self.doc_host.device_id()),
            );
        }
        let reply = self.forward(target, method, params).await;
        let Some(previews) = &self.previews else {
            return reply;
        };
        let value = match &reply {
            Ok(RpcReply::Value(value)) => Some(value.clone()),
            _ => None,
        };
        match method {
            methods::START_AGENT_LOGIN => {
                let Some(start) =
                    value.and_then(|v| serde_json::from_value::<AgentLoginStart>(v).ok())
                else {
                    return reply;
                };
                if let Some(port) = start.callback_port
                    && let Err(error) = if crate::agent_accounts::tunnel_port_allowed(
                        port,
                        Some(start.url.as_str()),
                    ) {
                        previews
                            .open_login_tunnel(&start.login_id, target, port, LOGIN_TUNNEL_TTL)
                            .await
                    } else {
                        Err(anyhow::anyhow!(
                            "The other device reported an unexpected sign-in port."
                        ))
                    }
                {
                    self.cancel_remote_login(target, &start.login_id).await;
                    return Err(RpcError::Failed(error.to_string()));
                }
                reply
            }
            methods::POLL_AGENT_LOGIN => {
                let Some(login_id) = login_id else {
                    return reply;
                };
                let poll = value.and_then(|v| serde_json::from_value::<AgentLoginPoll>(v).ok());
                match poll {
                    Some(poll) if poll.status == AgentLoginStatus::Pending => {
                        if let Some(port) = poll.callback_port
                            && let Err(error) = if crate::agent_accounts::tunnel_port_allowed(
                                port,
                                poll.url.as_deref(),
                            ) {
                                previews
                                    .open_login_tunnel(&login_id, target, port, LOGIN_TUNNEL_TTL)
                                    .await
                            } else {
                                Err(anyhow::anyhow!(
                                    "The other device reported an unexpected sign-in port."
                                ))
                            }
                        {
                            self.cancel_remote_login(target, &login_id).await;
                            return RpcReply::value(&AgentLoginPoll {
            code: None,
                                status: AgentLoginStatus::Error,
                                message: Some(error.to_string()),
                                url: None,
                                callback_port: None,
                            });
                        }
                        reply
                    }
                    _ => {
                        previews.close_login_tunnel(&login_id);
                        reply
                    }
                }
            }
            _ => {
                if let Some(login_id) = login_id {
                    previews.close_login_tunnel(&login_id);
                }
                reply
            }
        }
    }

    async fn cancel_remote_login(&self, target: &str, login_id: &str) {
        let params = serde_json::json!({ "loginId": login_id, "targetDeviceId": target });
        if let Err(error) = self
            .forward(target, methods::CANCEL_AGENT_LOGIN, params)
            .await
        {
            tracing::debug!(%error, "cancelling the remote login failed (best-effort)");
        }
    }

    async fn follow_update_status(
        &self,
        target: String,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        const RETRY: std::time::Duration = std::time::Duration::from_millis(500);
        const ASK_AGAIN: std::time::Duration = std::time::Duration::from_secs(30);
        let first = match self.forward(&target, methods::UPDATE_STATUS, params.clone()).await? {
            RpcReply::Stream(stream) => stream,
            value @ RpcReply::Value(_) => return Ok(value),
        };
        let rpc = self.clone();
        let followed = (Some(first), None::<serde_json::Value>);
        let stream = futures::stream::unfold(followed, move |(mut current, mut last)| {
            let (rpc, target, params) = (rpc.clone(), target.clone(), params.clone());
            async move {
                loop {
                    if let Some(stream) = current.as_mut() {
                        match tokio::time::timeout(ASK_AGAIN, stream.next()).await {
                            Ok(Some(item)) => {
                                if last.as_ref() == Some(&item) {
                                    continue;
                                }
                                last = Some(item.clone());
                                return Some((item, (current, last)));
                            }
                            Ok(None) => {
                                current = None;
                                tokio::time::sleep(RETRY).await;
                            }
                            Err(_) => {}
                        }
                    } else {
                        tokio::time::sleep(RETRY).await;
                    }
                    if let Ok(RpcReply::Stream(stream)) =
                        rpc.forward(&target, methods::UPDATE_STATUS, params.clone()).await
                    {
                        current = Some(stream);
                    }
                }
            }
        });
        Ok(RpcReply::Stream(stream.boxed()))
    }

    async fn forward_apply_update(
        &self,
        target: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        if let Some(links) = &self.links
            && let Err(err) = links.client(target).await
        {
            tracing::info!(%target, error = %err, "update asked of a device that can't be reached");
            return Err(RpcError::Failed(
                "That device can't be reached right now, so the update didn't start.".into(),
            ));
        }
        self.forward(target, methods::APPLY_UPDATE, params).await
    }

    async fn forward_api_key(&self, target: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        if !cielon_rpc::caller().is_local() {
            return Err(RpcError::Failed(
                "An API key is sent to another device only from this computer's own Cielon.".into(),
            ));
        }
        let p: AddAgentApiKeyParams = serde_json::from_value(params.clone())
            .map_err(|_| RpcError::BadParams("expected {harness, provider, key}".into()))?;
        if let Some(name) = crate::agent_accounts::key_name(p.name.as_deref().unwrap_or_default())
            .map_err(|e| RpcError::Failed(e.to_string()))?
            && crate::agent_accounts::name_holds_key(&name, p.key.trim())
        {
            return Err(RpcError::Failed("That looks like a key — give it a name instead.".into()));
        }
        if cielon_proto::is_cloud_device(target, "")
            || crate::cloud_accounts::is_cloud_accounts_target(target)
            || target == "org-cloud"
        {
            return Err(RpcError::Failed(CLOUD_KEYS_IN_VAULT.into()));
        }
        self.forward(target, methods::ADD_AGENT_API_KEY, params)
            .await
            .map_err(older_key_engine)
    }

    fn forward_target_chat_id(
        &self,
        target: &str,
        method: &str,
        params: &serde_json::Value,
    ) -> Option<String> {
        let local_device = self.doc_host.device_id();
        let own_devices: HashSet<String> = self
            .workspace
            .read_devices()
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.id)
            .collect();
        let target_is_own = target == local_device || own_devices.contains(target);

        let is_shared_host_chat = |chat_id: &str| -> bool {
            let base = chat_id.split_once("--sub--").map_or(chat_id, |(b, _)| b);
            if let Some(share) = self.org_sync.share_for(base) {
                let matches_host = share.host_device_id == target
                    || self
                        .workspace
                        .chat(base)
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.device_id == target);
                if matches_host && (share.role != cielon_proto::ShareRole::Owner || !target_is_own) {
                    return true;
                }
            }
            !target_is_own
                && self
                    .workspace
                    .chat(base)
                    .ok()
                    .flatten()
                    .is_some_and(|c| c.device_id == target)
        };

        let explicit = params
            .get("chatId")
            .and_then(|v| v.as_str())
            .or_else(|| {
                params
                    .get("target")
                    .and_then(|t| t.get("chatId"))
                    .and_then(|v| v.as_str())
            });
        if let Some(chat_id) = explicit
            && is_shared_host_chat(chat_id)
        {
            return Some(chat_id.to_owned());
        }

        if matches!(
            method,
            methods::SUBSCRIBE_TERMINAL
                | methods::WRITE_TERMINAL
                | methods::RESIZE_TERMINAL
                | methods::CLOSE_TERMINAL
                | methods::TERMINAL_STATUS
        ) && let Some(tid) = params.get("terminalId").and_then(|v| v.as_str())
            && let Some(chat_id) = self
                .shared_targets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .terminal_chats
                .get(tid)
                .cloned()
            && is_shared_host_chat(&chat_id)
        {
            return Some(chat_id);
        }

        if matches!(method, methods::READ_COMMAND_OUTPUT | methods::STOP_COMMAND)
            && let Some(cid) = params.get("id").and_then(|v| v.as_str())
            && let Some(chat_id) = self
                .shared_targets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .command_chats
                .get(cid)
                .cloned()
            && is_shared_host_chat(&chat_id)
        {
            return Some(chat_id);
        }

        let space_id = params
            .get("spaceId")
            .and_then(|v| v.as_str())
            .or_else(|| {
                params
                    .get("target")
                    .and_then(|t| t.get("spaceId"))
                    .and_then(|v| v.as_str())
            });
        let cwd = params
            .get("cwd")
            .and_then(|v| v.as_str())
            .or_else(|| params.get("repoPath").and_then(|v| v.as_str()))
            .or_else(|| {
                params
                    .get("target")
                    .and_then(|t| t.get("checkoutPath"))
                    .and_then(|v| v.as_str())
            });

        let shares = self.org_sync.watch_shares().borrow().clone();
        let chats = self.workspace.read_chats().unwrap_or_default();
        let matching_shares: Vec<String> = shares
            .iter()
            .filter(|s| s.role != cielon_proto::ShareRole::Owner || !target_is_own)
            .filter(|s| {
                s.host_device_id == target
                    || chats
                        .iter()
                        .any(|c| c.id == s.chat_id && c.device_id == target)
            })
            .filter(|s| {
                if let Some(sid) = space_id {
                    let chat_space = chats
                        .iter()
                        .find(|c| c.id == s.chat_id)
                        .and_then(|c| c.space_id.as_deref());
                    if chat_space != Some(sid) {
                        return false;
                    }
                }
                if let Some(dir) = cwd {
                    let chat_cwd = chats
                        .iter()
                        .find(|c| c.id == s.chat_id)
                        .and_then(|c| c.cwd.as_deref());
                    if chat_cwd != Some(dir) {
                        return false;
                    }
                }
                true
            })
            .map(|s| s.chat_id.clone())
            .collect();
        if matching_shares.len() == 1 {
            return matching_shares.into_iter().next();
        }
        None
    }

    async fn forward(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let chat_id = self.forward_target_chat_id(target, method, &params);
        self.forward_for_chat(target, chat_id.as_deref(), method, params)
            .await
    }

    fn is_blocked_local_share_target(&self, target: &str, chat_id: Option<&str>) -> bool {
        if let Some(cid) = chat_id {
            return self.doc_host.is_non_owner_local_share(cid);
        }
        if target == self.doc_host.device_id()
            || self
                .workspace
                .read_devices()
                .unwrap_or_default()
                .iter()
                .any(|d| d.id == target)
        {
            return false;
        }
        let mut saw_target = false;
        for share in self.org_sync.shares_snapshot() {
            if share.host_device_id == target {
                saw_target = true;
                if share.role == cielon_proto::ShareRole::Owner
                    || share.host_kind != cielon_proto::SessionHostKind::Local
                {
                    return false;
                }
            }
        }
        saw_target
    }

    async fn forward_for_chat(
        &self,
        target: &str,
        chat_id: Option<&str>,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        if self.is_blocked_local_share_target(target, chat_id) {
            return Err(RpcError::PermissionDenied(
                "Direct device access is disabled for local shared sessions.".into(),
            ));
        }
        let Some(links) = &self.links else {
            return Err(RpcError::Failed(format!(
                "cannot reach device {target}: remote routing unavailable (offline)"
            )));
        };
        let client = links.client_for_chat(target, chat_id).await?;
        if is_stream_method(method) {
            if matches!(
                method,
                methods::OWN_VOICE_V2
                    | methods::WATCH_CHECKOUT_CHANGE_REQUEST
                    | methods::WATCH_WORKSPACE_GIT_STATUS
                    | methods::WATCH_HARNESS_UPDATES
                    | methods::WATCH_BACKGROUND_COMMANDS
            ) {
                let rx = match client.subscribe_checked(method, params).await {
                    Ok(rx) => rx,
                    Err(err) => {
                        if should_invalidate_link(&err) {
                            links.invalidate_chat(target, chat_id);
                        }
                        return Err(err);
                    }
                };
                let stream = futures::stream::unfold((rx, client), |(mut rx, client)| async move {
                    rx.recv().await.map(|item| (item, (rx, client)))
                });
                return Ok(RpcReply::Stream(stream.boxed()));
            }
            let rx = match client.subscribe_scoped(method, params).await {
                Ok(rx) => rx,
                Err(err) => {
                    if should_invalidate_link(&err) {
                        links.invalidate_chat(target, chat_id);
                    }
                    return Err(err);
                }
            };
            let stream = futures::stream::unfold((rx, client), |(mut rx, client)| async move {
                rx.recv().await.map(|item| (item, (rx, client)))
            });
            return Ok(RpcReply::Stream(stream.boxed()));
        }
        let deadline = forward_deadline(method);
        let tracked_chat = chat_id
            .map(str::to_owned)
            .or_else(|| params.get("chatId").and_then(|v| v.as_str()).map(str::to_owned));
        match tokio::time::timeout(deadline, client.call(method, params)).await {
            Ok(Ok(value)) => {
                if method == methods::OPEN_TERMINAL
                    && let Some(cid) = tracked_chat.as_deref()
                    && let Some(tid) = value.get("id").and_then(|v| v.as_str())
                {
                    self.shared_targets
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .record_terminal(tid, cid);
                }
                if method == methods::RUN_COMMAND
                    && let Some(cid) = tracked_chat.as_deref()
                    && let Some(cmd_id) = value.get("id").and_then(|v| v.as_str())
                {
                    self.shared_targets
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .record_command(cmd_id, cid);
                }
                Ok(RpcReply::Value(value))
            }
            Ok(Err(err)) => {
                if should_invalidate_link(&err) {
                    links.invalidate_chat(target, chat_id);
                }
                Err(err)
            }
            Err(_) if method == methods::APPLY_HARNESS_UPDATE => {
                Err(RpcError::Failed(
                    "The update is still running on that device. Its row shows how it ends.".into(),
                ))
            }
            Err(_) => {
                links.invalidate_chat(target, chat_id);
                Err(RpcError::Transport(format!(
                    "no reply from device {target} for {method} within {}s",
                    deadline.as_secs()
                )))
            }
        }
    }

    fn show_command(&self, device: Option<&str>, started: &serde_json::Value) {
        let cielon_rpc::Caller::Agent { chat: Some(chat) } = cielon_rpc::caller() else {
            return;
        };
        let Some(id) = started["id"].as_str() else {
            return;
        };
        let name = device.and_then(|device| {
            self.workspace
                .read_devices()
                .ok()?
                .into_iter()
                .find(|d| d.id == device)
                .map(|d| d.name)
        });
        let task = crate::commands::CommandTask {
            device: device.map(str::to_owned),
            id: id.to_owned(),
            task: cielon_proto::BackgroundTask {
                id: match device {
                    Some(device) => format!("{id}@{device}"),
                    None => id.to_owned(),
                },
                command: started["command"].as_str().unwrap_or_default().to_owned(),
                description: name.map(|name| format!("on {name}")),
                started_at: chrono::Utc::now(),
            },
        };
        let follower = self.clone();
        let (chat_id, device) = (chat.clone(), task.device.clone());
        self.commands.show(&self.sessions, &chat, task, move || {
            tokio::spawn(follower.follow_commands(chat_id, device))
        });
    }

    async fn follow_commands(self, chat: String, device: Option<String>) {
        if device
            .as_deref()
            .is_some_and(|target| self.is_blocked_local_share_target(target, Some(&chat)))
        {
            self.sessions.retain_commands(&chat, &device, |_| false);
            return;
        }
        const COMMANDS_UNREACHABLE: Duration = Duration::from_secs(120);
        const REDIAL: Duration = Duration::from_secs(3);
        let heartbeat_every =
            Duration::from_millis(cielon_proto::view::SESSION_HEARTBEAT_MS as u64 / 2);
        let mut heartbeat = tokio::time::interval(heartbeat_every);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut lost_since: Option<tokio::time::Instant> = None;
        loop {
            let watched = match &device {
                None => Ok(self.commands.watch(chat.clone())),
                Some(target) => match self
                    .forward(
                        target,
                        methods::WATCH_BACKGROUND_COMMANDS,
                        serde_json::json!({ "chatId": chat }),
                    )
                    .await
                {
                    Ok(RpcReply::Stream(stream)) => Ok(stream),
                    Ok(RpcReply::Value(_)) => Err(()),
                    Err(RpcError::PermissionDenied(error)) => {
                        tracing::debug!(%chat, %target, %error, "commands' device denied peer access; stopping follower");
                        self.sessions.retain_commands(&chat, &device, |_| false);
                        return;
                    }
                    Err(error) => {
                        tracing::debug!(%chat, %target, %error, "commands' device not followed yet");
                        Err(())
                    }
                },
            };
            if let Ok(mut listed) = watched {
                lost_since = None;
                loop {
                    tokio::select! {
                        item = listed.next() => {
                            let Some(item) = item else { break };
                            let running: HashSet<String> = item
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter(|c| c["status"] == "running")
                                .filter_map(|c| c["id"].as_str().map(str::to_owned))
                                .collect();
                            self.sessions.retain_commands(&chat, &device, |id| running.contains(id));
                            if !self.commands.followed(&self.sessions, &chat, &device) {
                                return;
                            }
                        }
                        _ = heartbeat.tick() => self.sessions.heartbeat(&chat),
                    }
                }
            }
            let since = *lost_since.get_or_insert_with(tokio::time::Instant::now);
            if since.elapsed() >= COMMANDS_UNREACHABLE {
                tracing::info!(%chat, ?device, "commands' device out of reach: no longer shown");
                self.sessions.retain_commands(&chat, &device, |_| false);
            }
            if !self.commands.followed(&self.sessions, &chat, &device) {
                return;
            }
            self.sessions.heartbeat(&chat);
            tokio::time::sleep(REDIAL).await;
        }
    }

    async fn remote_terminal(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        use crate::remote_terminals::Write;
        let relay: std::sync::Arc<dyn crate::remote_terminals::Relay> =
            std::sync::Arc::new(self.clone());
        let ok = || RpcReply::value(&serde_json::json!({ "ok": true }));
        match method {
            methods::SUBSCRIBE_TERMINAL => {
                let p: SubscribeTerminalParams = parse_params(params)?;
                let direct = self.previews.clone().map(|previews| {
                    std::sync::Arc::new(previews)
                        as std::sync::Arc<dyn crate::remote_terminals::Direct>
                });
                let stream = self
                    .remote_terminals
                    .subscribe(
                        relay,
                        direct,
                        target,
                        &p.terminal_id,
                        p.after_seq.unwrap_or(0),
                        p.host_replies,
                    )
                    .await?;
                Ok(RpcReply::Stream(stream))
            }
            methods::WRITE_TERMINAL => {
                let p: WriteTerminalParams = parse_params(params)?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&p.data)
                    .unwrap_or_else(|_| p.data.into_bytes());
                self.remote_terminals
                    .send(&relay, target, &p.terminal_id, Write::Input(bytes))?;
                ok()
            }
            methods::RESIZE_TERMINAL => {
                let p: ResizeTerminalParams = parse_params(params)?;
                self.remote_terminals.send(
                    &relay,
                    target,
                    &p.terminal_id,
                    Write::Resize {
                        cols: p.cols,
                        rows: p.rows,
                    },
                )?;
                ok()
            }
            _ => {
                let p: TerminalIdParams = parse_params(params.clone())?;
                let reply = self.forward(target, method, params).await;
                if reply.is_ok() {
                    self.remote_terminals.ended(target, &p.terminal_id);
                }
                reply
            }
        }
    }

    async fn prepare_voice_bridge(
        &self,
        chat: &str,
    ) -> Result<
        (
            cielon_harness::codex::realtime::RealtimeHandle,
            tokio::sync::broadcast::Receiver<cielon_proto::voice::VoiceEvent>,
            std::sync::Arc<crate::sessions::VoiceActivity>,
        ),
        cielon_proto::voice::VoiceRejection,
    > {
        use cielon_proto::voice::VoiceRejection;
        if !self
            .registry
            .resolve(HarnessId::Codex)
            .is_ok_and(|codex| codex.installed())
        {
            return Err(VoiceRejection::NativeRuntimeUnavailable);
        }
        let mut request = self
            .doc_host
            .request_from_chat_row(chat, "")
            .ok_or(VoiceRejection::Unsupported)?;
        if request.cwd.is_empty() {
            request.cwd = "~".into();
        }
        self.sessions
            .start_idle(chat, request)
            .await
            .map_err(|_| VoiceRejection::Unsupported)?;
        self.sessions
            .take_voice_bridge(chat)
            .ok_or(VoiceRejection::Unsupported)
    }

    fn known_chat_harness(
        &self,
        chat_id: &str,
        chat: Option<&cielon_proto::Chat>,
        param_harness: Option<HarnessId>,
    ) -> Option<HarnessId> {
        chat.and_then(|c| c.config.as_ref())
            .map(|c| c.harness)
            .or_else(|| self.workspace.chat_config(chat_id).map(|c| c.harness))
            .or_else(|| {
                chat.and_then(|c| c.harness_session_harness.as_deref())
                    .and_then(HarnessId::from_slug)
            })
            .or_else(|| self.sessions.live_harness(chat_id))
            .or_else(|| self.sessions.last_request(chat_id).and_then(|r| r.harness))
            .or(param_harness)
    }

    fn sync_share_owner_driven_reason(&self, chat_id: &str, harness: HarnessId) {
        let Some(share) = self.org_sync.direct_share_for(chat_id) else {
            return;
        };
        if share.role != cielon_proto::ShareRole::Owner {
            return;
        }
        let host_kind = effective_share_host_kind(&share);
        if host_kind == cielon_proto::SessionHostKind::OrgCloud {
            return;
        }
        let local_device_id = self.doc_host.device_id();
        let is_local_host = !local_device_id.is_empty() && share.host_device_id == local_device_id;
        let is_remote_personal_cloud =
            !is_local_host && host_kind == cielon_proto::SessionHostKind::PersonalCloud;
        if !is_local_host && !is_remote_personal_cloud {
            return;
        }
        if !self.org_sync.has_edge() || self.org_sync.active_org_id().is_none() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let workspace = self.workspace.clone();
        let org_sync = self.org_sync.clone();
        let chat_id = chat_id.to_owned();
        if is_local_host {
            let doc_host = self.doc_host.clone();
            rt.spawn(async move {
                let reason = doc_host
                    .owner_driven_reason_for_chat(&chat_id, host_kind, harness)
                    .await
                    .map(str::to_owned);
                if workspace
                    .chat_config(&chat_id)
                    .is_some_and(|c| c.harness != harness)
                {
                    return;
                }
                org_sync.sync_share_owner_driven_reason(&chat_id, reason);
            });
        } else {
            let cloud = self.cloud_for(cielon_proto::CloudScope::Personal);
            rt.spawn(async move {
                let reason =
                    crate::cloud_accounts::personal_cloud_owner_driven_reason(&cloud, harness)
                        .await;
                if workspace
                    .chat_config(&chat_id)
                    .is_some_and(|c| c.harness != harness)
                {
                    return;
                }
                org_sync.sync_share_owner_driven_reason(&chat_id, reason.map(str::to_owned));
            });
        }
    }

    async fn mutate(&self, params: MutateParams) -> Result<(), RpcError> {
        let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
        match params {
            MutateParams::CreateChat {
                chat_id,
                space_id,
                device_id,
                config,
                branch,
                cwd,
                parent_chat_id,
                child_kind,
                cloud: _,
                cloud_reach: _,
                cloud_scope: _,
                kind,
                navigator,
                isolation: _,
            } => {
                tracing::debug!(target: "first_word", chat = %chat_id, "create chat");
                let parent_chat_id = parent_chat_id
                    .filter(|parent| !cielon_proto::voice::is_orchestrator_chat(parent));
                let navigator = match (kind, navigator) {
                    (cielon_proto::ChatKind::Navigator, nav_opt) => {
                        let s = self.navigator_store().settings();
                        let mut nav = nav_opt.unwrap_or_else(|| cielon_proto::NavigatorConfig {
                            crew_preset_id: Some(s.default_crew_preset_id.clone()),
                            worker_access: None,
                            require_reviewer: None,
                            ..Default::default()
                        });
                        nav.avatar = Some(cielon_proto::pick_navigator_avatar(
                            &chat_id,
                            nav.avatar.as_deref(),
                            s.default_avatar.as_deref(),
                        ));
                        nav.name = cielon_proto::normalize_navigator_name(nav.name.as_deref());
                        nav.accent_hue = cielon_proto::normalize_navigator_hue(nav.accent_hue);
                        Some(nav)
                    }
                    (_, mut nav) => {
                        if let Some(n) = nav.as_mut() {
                            n.name = cielon_proto::normalize_navigator_name(n.name.as_deref());
                            n.accent_hue = cielon_proto::normalize_navigator_hue(n.accent_hue);
                        }
                        nav
                    }
                };
                self.workspace
                    .create_chat_hosted_with_kind(
                        &chat_id,
                        space_id.as_deref(),
                        device_id.as_deref(),
                        None,
                        config,
                        cwd,
                        parent_chat_id,
                        child_kind,
                        kind,
                        navigator,
                    )
                    .map_err(failed)?;
                if let Some(branch) = branch.as_deref().filter(|b| !b.is_empty()) {
                    self.workspace
                        .set_chat_branch(&chat_id, branch)
                        .map_err(failed)?;
                }
                Ok(())
            }
            MutateParams::CreateSpace {
                space_id,
                device_id,
                path,
                name,
                git_detected,
                github_repo,
            } => match github_repo {
                Some(repo) if cielon_proto::is_cloud_device(&device_id, "") => self
                    .workspace
                    .create_cloud_space(&space_id, &device_id, &path, name, &repo)
                    .map_err(failed),
                _ => self
                    .workspace
                    .create_space(&space_id, &device_id, &path, name, git_detected)
                    .map_err(failed),
            },
            MutateParams::RenameSpace { space_id, name } => self
                .workspace
                .rename_space(&space_id, name.as_deref())
                .map_err(failed)
                .map(drop),
            MutateParams::SetSpaceIcon { space_id, icon } => {
                let icon = match icon.map(cielon_proto::SpaceIcon::normalized).transpose() {
                    Ok(icon) => icon.flatten(),
                    Err(part) => return Err(RpcError::BadParams(format!("invalid icon: {part}"))),
                };
                match self.workspace.set_space_icon(&space_id, icon.as_ref()) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(RpcError::Failed(format!("no such project: {space_id}"))),
                    Err(e) => Err(failed(e)),
                }
            }
            MutateParams::DeleteSpace { space_id } => {
                let chats = self.workspace.read_chats().unwrap_or_default();
                let root_chats: Vec<cielon_proto::Chat> = chats
                    .iter()
                    .filter(|chat| chat.space_id.as_deref() == Some(space_id.as_str()))
                    .cloned()
                    .collect();
                let mut root_descendants: Vec<(String, Vec<String>)> = Vec::new();
                let mut orphan_ids: Vec<String> = Vec::new();
                let mut seen_space: std::collections::HashSet<String> =
                    root_chats.iter().map(|c| c.id.clone()).collect();
                let mut cloud_chats: Vec<(String, cielon_proto::CloudScope)> = Vec::new();
                let mut seen_cloud: std::collections::HashSet<String> =
                    std::collections::HashSet::new();

                for chat in &root_chats {
                    if let Some(parent_id) = chat.parent_chat_id.as_deref()
                        && let Some(ancestor) = self.org_sync.share_for(parent_id)
                        && ancestor.role == cielon_proto::ShareRole::Owner
                    {
                        self.org_sync.note_share_child(&chat.id, &ancestor.chat_id);
                    }
                    if cielon_proto::is_cloud_device(&chat.device_id, "")
                        && seen_cloud.insert(chat.id.clone())
                    {
                        cloud_chats.push((chat.id.clone(), chat_cloud_scope(&chat.device_id)));
                    }
                    let desc = chat_descendants(&chats, &chat.id);
                    let mut child_ids = Vec::with_capacity(desc.len());
                    for (desc_id, desc_scope) in desc {
                        if let Some(scope) = desc_scope
                            && seen_cloud.insert(desc_id.clone())
                        {
                            cloud_chats.push((desc_id.clone(), scope));
                        }
                        if seen_space.insert(desc_id.clone()) {
                            orphan_ids.push(desc_id.clone());
                        }
                        child_ids.push(desc_id);
                    }
                    root_descendants.push((chat.id.clone(), child_ids));
                }

                let deleted = self.workspace.delete_space(&space_id).map_err(failed)?;
                for orphan in &orphan_ids {
                    if let Err(err) = self.workspace.delete_chat(orphan) {
                        tracing::warn!(chat = %orphan, error = %err, "deleting a deleted space chat's child failed");
                    }
                }
                for (chat_id, child_ids) in &root_descendants {
                    self.org_sync.delete_share_on_chat_delete(chat_id, child_ids);
                }
                for chat_id in &deleted.chat_ids {
                    if !root_descendants.iter().any(|(id, _)| id == chat_id) {
                        self.org_sync.delete_share_on_chat_delete(chat_id, &[]);
                    }
                }
                self.delete_cloud_machines(cloud_chats);
                let sessions = self.sessions.clone();
                let doc_host = self.doc_host.clone();
                let mut all_teardown = deleted.chat_ids;
                for orphan in orphan_ids {
                    if !all_teardown.contains(&orphan) {
                        all_teardown.push(orphan);
                    }
                }
                tokio::spawn(async move {
                    for chat_id in all_teardown {
                        if let Err(err) = sessions.terminate(&chat_id).await {
                            tracing::debug!(chat = %chat_id, error = %err, "deleteSpace teardown skipped");
                        }
                        doc_host.purge_chat_async(&chat_id).await;
                    }
                });
                Ok(())
            }
            MutateParams::RenameChat { chat_id, title } => {
                let renamed = self.workspace.rename_chat(&chat_id, &title).map_err(failed)?;
                if renamed {
                    self.org_sync.sync_share_title(&chat_id, &title);
                }
                Ok(())
            }
            MutateParams::SetChatBranch { chat_id, branch } => self
                .workspace
                .set_chat_branch(&chat_id, &branch)
                .map_err(failed)
                .map(drop),
            MutateParams::SetChatCwd { chat_id, cwd } => {
                self.voice.retire_chat(&chat_id);
                self.workspace
                    .set_chat_cwd(&chat_id, &cwd)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::SetChatActivity {
                chat_id,
                last_message_at,
                created_at,
            } => self
                .workspace
                .set_chat_activity(&chat_id, last_message_at, created_at)
                .map_err(failed)
                .map(drop),
            MutateParams::SetChatHost { chat_id, device_id } => {
                self.voice.retire_chat(&chat_id);
                self.workspace
                    .set_chat_host(&chat_id, &device_id)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::SetChatArchived {
                chat_id,
                archived,
                ..
            } => {
                if self.workspace.chat(&chat_id).map_err(failed)?.is_none()
                    && self
                        .org_sync
                        .share_for(&chat_id)
                        .is_some_and(|s| s.role != cielon_proto::ShareRole::Owner)
                {
                    return Err(RpcError::PermissionDenied(
                        "only the chat owner can archive or unarchive a shared chat".into(),
                    ));
                }
                self.workspace
                    .set_chat_archived(&chat_id, archived)
                    .map_err(failed)?;
                self.org_sync.sync_share_archived(&chat_id, archived);
                Ok(())
            }
            MutateParams::ChangeSidebarPin { change } => {
                self.workspace.change_sidebar_pin(&change).map_err(failed)
            }
            MutateParams::SetChatConfig { chat_id, config } => {
                tracing::debug!(target: "first_word", chat = %chat_id, "set chat config");
                let switching = self
                    .workspace
                    .chat(&chat_id)
                    .map_err(failed)?
                    .and_then(|chat| chat.config)
                    .is_some_and(|current| current.harness != config.harness);
                if switching && self.sessions.turn_in_flight(&chat_id) {
                    return Err(RpcError::Failed(
                        "Wait for the current turn to finish before switching provider".into(),
                    ));
                }
                if switching && !self.host_switches_providers(&chat_id) {
                    return Err(RpcError::Failed(
                        "This chat's computer needs a newer Cielon to switch provider".into(),
                    ));
                }
                self.voice.retire_chat(&chat_id);
                self.workspace
                    .set_chat_config(&chat_id, &config)
                    .map_err(failed)?;
                self.sync_share_owner_driven_reason(&chat_id, config.harness);
                Ok(())
            }
            MutateParams::SetChatNavigator {
                chat_id,
                kind,
                mut navigator,
            } => {
                if let Some(nav) = navigator.as_mut() {
                    nav.name = cielon_proto::normalize_navigator_name(nav.name.as_deref());
                    nav.accent_hue = cielon_proto::normalize_navigator_hue(nav.accent_hue);
                }
                self.workspace
                    .set_chat_navigator(&chat_id, kind, navigator.as_ref())
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::DeleteChat { chat_id } => {
                if self.workspace.chat(&chat_id).map_err(failed)?.is_none()
                    && self
                        .org_sync
                        .share_for(&chat_id)
                        .is_some_and(|s| s.role != cielon_proto::ShareRole::Owner)
                {
                    return Err(RpcError::PermissionDenied(
                        "only the chat owner can delete a shared chat".into(),
                    ));
                }
                let all_chats = self.workspace.read_chats().unwrap_or_default();
                let root_chat = all_chats.iter().find(|c| c.id == chat_id);
                // Record child->root share link before workspace.delete_chat removes the chat row.
                if let Some(root) = root_chat
                    && let Some(mut cur_parent) = root.parent_chat_id.as_deref()
                {
                    let mut seen = std::collections::HashSet::new();
                    for _ in 0..12 {
                        if !seen.insert(cur_parent) {
                            break;
                        }
                        if let Some(share) = self.org_sync.direct_share_for(cur_parent)
                            && share.role == cielon_proto::ShareRole::Owner
                        {
                            self.org_sync.note_share_child(&chat_id, &share.chat_id);
                            break;
                        }
                        match all_chats
                            .iter()
                            .find(|c| c.id == cur_parent)
                            .and_then(|c| c.parent_chat_id.as_deref())
                        {
                            Some(next) => cur_parent = next,
                            None => break,
                        }
                    }
                }
                let root_scope = root_chat
                    .filter(|chat| cielon_proto::is_cloud_device(&chat.device_id, ""))
                    .map(|chat| chat_cloud_scope(&chat.device_id));
                let descendants = chat_descendants(&all_chats, &chat_id);
                let mut cloud_targets: Vec<(String, cielon_proto::CloudScope)> = Vec::new();
                if let Some(scope) = root_scope {
                    cloud_targets.push((chat_id.clone(), scope));
                }
                for (id, scope) in &descendants {
                    if let Some(scope) = scope {
                        cloud_targets.push((id.clone(), *scope));
                    }
                }
                let children: Vec<String> = descendants.into_iter().map(|(id, _)| id).collect();
                self.clear_pending_auto_writer(&chat_id);
                self.voice.retire_chat(&chat_id);
                for child in &children {
                    self.clear_pending_auto_writer(child);
                    self.voice.retire_chat(child);
                }
                self.workspace.delete_chat(&chat_id).map_err(failed)?;
                for child in &children {
                    if let Err(err) = self.workspace.delete_chat(child) {
                        tracing::warn!(chat = %child, error = %err, "deleting a deleted chat's child failed");
                    }
                }
                self.org_sync
                    .delete_share_on_chat_delete(&chat_id, &children);
                // Terminate active session runs BEFORE purging DocHost handles/snapshots.
                if let Err(err) = self.sessions.terminate(&chat_id).await {
                    tracing::debug!(chat = %chat_id, error = %err, "deleteChat teardown skipped");
                }
                self.doc_host.purge_chat_async(&chat_id).await;
                for child in &children {
                    if let Err(err) = self.sessions.terminate(child).await {
                        tracing::debug!(chat = %child, error = %err, "deleteChat child teardown skipped");
                    }
                    self.doc_host.purge_chat_async(child).await;
                }
                if !cloud_targets.is_empty() {
                    self.delete_cloud_machines(cloud_targets);
                }
                Ok(())
            }
            MutateParams::RenameDevice { device_id, name } => self
                .workspace
                .rename_device(&device_id, &name)
                .map_err(failed)
                .map(drop),
            MutateParams::RemoveDevice { device_id } => {
                if device_id == self.workspace.device_id() {
                    return Err(RpcError::BadParams("this_device".into()));
                }
                let row = self
                    .workspace
                    .read_devices()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|d| d.id == device_id);
                let cloud = cielon_proto::is_cloud_device(&device_id, "")
                    || row.as_ref().is_some_and(|d| {
                        cielon_proto::is_cloud_device(&d.id, &d.platform)
                            || d.capabilities.iter().any(|c| {
                                c == cielon_proto::CLOUD_SESSION_CAPABILITY || c == cielon_proto::CLOUD_ACCOUNT_CAPABILITY
                            })
                    });
                if cloud {
                    return Err(RpcError::BadParams("cloud_device".into()));
                }
                if self.workspace.peer_liveness(&device_id) == cielon_rpc::PeerLiveness::Live {
                    return Err(RpcError::Failed("device_online".into()));
                }
                self.workspace
                    .delete_device(&device_id)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::SetChatSleep { chat_id, until } => {
                let until = match until {
                    Some(ms) => Some(
                        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
                            .ok_or_else(|| RpcError::BadParams("until is no time".into()))?,
                    ),
                    None => None,
                };
                self.workspace
                    .set_chat_sleep(&chat_id, until)
                    .map_err(failed)
                    .map(drop)
            }
            MutateParams::MarkChatSeen { chat_id, at } => {
                let at = at
                    .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis)
                    .unwrap_or_else(chrono::Utc::now);
                self.workspace
                    .mark_chat_seen(&chat_id, at)
                    .map_err(failed)
                    .map(drop)
            }
        }
    }
}

fn chat_cloud_scope(device_id: &str) -> cielon_proto::CloudScope {
    if cielon_proto::is_org_cloud_device(device_id) {
        cielon_proto::CloudScope::Org
    } else {
        cielon_proto::CloudScope::Personal
    }
}

fn effective_share_host_kind(
    share: &cielon_proto::ShareSummary,
) -> cielon_proto::SessionHostKind {
    if share.host_kind == cielon_proto::SessionHostKind::OrgCloud
        || cielon_proto::is_org_cloud_device(&share.host_device_id)
    {
        cielon_proto::SessionHostKind::OrgCloud
    } else if share.host_kind == cielon_proto::SessionHostKind::PersonalCloud
        || cielon_proto::is_cloud_device(&share.host_device_id, "")
    {
        cielon_proto::SessionHostKind::PersonalCloud
    } else {
        cielon_proto::SessionHostKind::Local
    }
}

fn parse_cloud_scope(params: &serde_json::Value) -> Result<cielon_proto::CloudScope, RpcError> {
    match params.get("scope") {
        None | Some(serde_json::Value::Null) => Ok(cielon_proto::CloudScope::Personal),
        Some(value) => serde_json::from_value::<cielon_proto::CloudScope>(value.clone())
            .map_err(|_| RpcError::BadParams("scope must be \"personal\" or \"org\"".into())),
    }
}

fn target_cloud_scope(
    target: &str,
    params: &serde_json::Value,
) -> Result<cielon_proto::CloudScope, RpcError> {
    if params.get("scope").is_some_and(|v| !v.is_null()) {
        return parse_cloud_scope(params);
    }
    if cielon_proto::is_org_cloud_device(target) || target == "org-cloud" {
        return Ok(cielon_proto::CloudScope::Org);
    }
    Ok(cielon_proto::CloudScope::Personal)
}

fn reject_peer_for_org(scope: cielon_proto::CloudScope) -> Result<(), RpcError> {
    if scope == cielon_proto::CloudScope::Org
        && matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. })
    {
        return Err(RpcError::PermissionDenied(
            "org cloud, vault, and billing RPCs are not permitted for peers".into(),
        ));
    }
    Ok(())
}

fn chat_descendants(
    chats: &[cielon_proto::Chat],
    root: &str,
) -> Vec<(String, Option<cielon_proto::CloudScope>)> {
    let mut out: Vec<(String, Option<cielon_proto::CloudScope>)> = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::from([root]);
    let mut frontier: Vec<&str> = vec![root];
    while let Some(parent) = frontier.pop() {
        for chat in chats {
            if chat.parent_chat_id.as_deref() != Some(parent) {
                continue;
            }
            if !seen.insert(chat.id.as_str()) {
                continue;
            }
            let on_cloud = cielon_proto::is_cloud_device(&chat.device_id, "");
            out.push((
                chat.id.clone(),
                on_cloud.then(|| chat_cloud_scope(&chat.device_id)),
            ));
            frontier.push(chat.id.as_str());
        }
    }
    out
}

fn should_invalidate_link(error: &RpcError) -> bool {
    matches!(
        error,
        RpcError::Closed | RpcError::Transport(_) | RpcError::PermissionDenied(_)
    )
}

fn change_request_rpc_error(error: ChangeRequestError) -> RpcError {
    let code = match error {
        ChangeRequestError::CliUnavailable => capability_errors::PULL_REQUESTS_CLI_UNAVAILABLE,
        ChangeRequestError::Authentication => capability_errors::PULL_REQUESTS_AUTHENTICATION,
        ChangeRequestError::RateLimited => capability_errors::PULL_REQUESTS_RATE_LIMITED,
        ChangeRequestError::Timeout => capability_errors::PULL_REQUESTS_TIMEOUT,
        ChangeRequestError::Decode => capability_errors::PULL_REQUESTS_DECODE,
        ChangeRequestError::RepositoryUnavailable
        | ChangeRequestError::UnsupportedRepository
        | ChangeRequestError::CommandFailed => capability_errors::PULL_REQUESTS_COMMAND_FAILED,
    };
    RpcError::Capability(code.into())
}

#[derive(Default)]
pub(crate) struct Installations(
    std::sync::Mutex<std::collections::HashMap<HarnessId, cielon_harness::CancellationToken>>,
);

struct Installing<'a> {
    installs: &'a Installations,
    harness: HarnessId,
    cancel: cielon_harness::CancellationToken,
}
impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.installs
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.harness);
    }
}
impl Installations {
    fn begin(&self, harness: HarnessId) -> Result<Installing<'_>, RpcError> {
        let mut installs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if installs.contains_key(&harness) {
            return Err(RpcError::Failed("already installing".into()));
        }
        let cancel = cielon_harness::CancellationToken::new();
        installs.insert(harness, cancel.clone());
        Ok(Installing {
            installs: self,
            harness,
            cancel,
        })
    }
    fn cancel(&self, harness: HarnessId) {
        if let Some(cancel) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&harness)
        {
            cancel.cancel();
        }
    }
}

async fn run_requested_install(
    harness: HarnessId,
    cancel: cielon_harness::CancellationToken,
) -> Result<(), cielon_harness::HarnessError> {
    #[cfg(test)]
    if let Ok(script) = std::env::var(format!("CIELON_INSTALLER_COMMAND_{harness:?}").to_uppercase())
        .or_else(|_| std::env::var(format!("ZERON_INSTALLER_COMMAND_{harness:?}").to_uppercase()))
    {
        return cielon_harness::install::install_with_command(harness, &script, cancel).await;
    }
    cielon_harness::install::install_harness(harness, cancel).await
}

async fn install_harness_with<F, Fut>(
    registry: &HarnessRegistry,
    harness: HarnessId,
    install: F,
) -> Result<Vec<crate::registry::HarnessDescriptor>, RpcError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), cielon_harness::HarnessError>>,
{
    if !registry.is_registered(harness) {
        return Err(RpcError::Failed(format!(
            "{harness:?} is not available on this device"
        )));
    }
    if !cielon_harness::install::can_install(harness) {
        return Err(RpcError::Failed(
            "No supported installer or required tools available on this device".into(),
        ));
    }
    install()
        .await
        .map_err(|error| RpcError::Failed(error.to_string()))?;
    cielon_harness::shell_env::allow_explicit_retry();
    Ok(registry.descriptors())
}

fn include_registry(params: &serde_json::Value) -> bool {
    params
        .get("includeRegistry")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn refresh_harnesses(params: &serde_json::Value) -> bool {
    params
        .get("refresh")
        .or_else(|| params.get("force"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn forward_deadline(method: &str) -> std::time::Duration {
    if method == methods::PREPARE_VOICE_V2 {
        return Duration::from_secs(65);
    }
    if method == methods::NEGOTIATE_VOICE_V2 {
        return Duration::from_secs(95);
    }
    use std::time::Duration;
    match method {
        methods::CLONE_REPO | methods::FETCH_ALL | methods::APPLY_UPDATE => {
            Duration::from_secs(15 * 60)
        }
        methods::INSTALL_HARNESS | methods::ADD_ACP_AGENT => Duration::from_secs(15 * 60),
        methods::LIST_ACP_REGISTRY => Duration::from_secs(60),
        methods::ADD_AGENT_API_KEY => crate::agent_accounts::HERMES_KEY_TIMEOUT * 2,
        methods::GET_ACP_AGENT_SIGN_IN | methods::SIGN_OUT_ACP_AGENT => Duration::from_secs(90),
        methods::CHECK_HARNESS_UPDATES => Duration::from_secs(4 * 60),
        methods::APPLY_HARNESS_UPDATE => crate::harness_updates::APPLY_REPLY_DEADLINE,
        methods::CREATE_WORKTREE => Duration::from_secs(120),
        methods::RUN_COMMAND => crate::commands::MAX_TIMEOUT + Duration::from_secs(30),
        methods::LIST_MODELS | methods::LIST_COMMANDS => Duration::from_secs(100),
        _ => Duration::from_secs(30),
    }
}

const LOGIN_TUNNEL_TTL: Duration = Duration::from_secs(15 * 60);

fn warm_signed_out(
    snapshot: Option<&cielon_proto::AgentAccountsSnapshot>,
    harness: cielon_proto::HarnessId,
    set: impl Fn(&str) -> bool,
) -> bool {
    use cielon_proto::HarnessId;
    let env: &[&str] = match harness {
        HarnessId::ClaudeCode => &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
        ],
        HarnessId::Codex => &["OPENAI_API_KEY", "CODEX_API_KEY"],
        _ => return false,
    };
    let Some(snapshot) = snapshot else {
        return false;
    };
    !env.iter().any(|name| set(name))
        && !snapshot
            .accounts
            .iter()
            .any(|account| account.harness == harness && account.active)
}

const CLOUD_KEYS_IN_VAULT: &str =
    "Cloud keeps API keys in its vault — add one in Settings → Providers → Cloud.";

fn older_key_engine(error: RpcError) -> RpcError {
    if error.to_string().contains("only answered over this device's local IPC") {
        RpcError::Failed(
            "That device's Cielon is too old to take an API key from another device. \
             Update Cielon there, or add the key on that device."
                .into(),
        )
    } else {
        error
    }
}

fn parse_github_full_name(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if let Some((owner, repo)) = crate::repos::parse_github_remote(trimmed) {
        return Some(format!("{owner}/{repo}"));
    }
    let trimmed = trimmed.trim_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let mut parts = trimmed.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty()
        || repo.is_empty()
        || parts.next().is_some()
        || !owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        || !repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn sanitize_forked_entries(
    entries: &[cielon_doc::SessionMessageEntry],
) -> Vec<cielon_doc::SessionMessageEntry> {
    entries
        .iter()
        .cloned()
        .map(|mut entry| {
            if entry.status == Some(cielon_doc::MessageStatus::Streaming) {
                entry.status = Some(cielon_doc::MessageStatus::Aborted);
            }
            for part in &mut entry.parts {
                match part {
                    cielon_doc::MessagePart::Input {
                        resolved, answers, ..
                    } => {
                        if !*resolved {
                            *resolved = true;
                            if answers.is_none() {
                                *answers = Some(Vec::new());
                            }
                        }
                    }
                    cielon_doc::MessagePart::Tool {
                        subagent_status: Some(status @ cielon_doc::SubagentStatus::Running),
                        ..
                    } => {
                        *status = cielon_doc::SubagentStatus::Failed;
                    }
                    _ => {}
                }
            }
            entry
        })
        .collect()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn entry_text_excerpt(entry: &cielon_doc::SessionMessageEntry, max_chars: usize) -> String {
    let mut chunks = Vec::new();
    for part in &entry.parts {
        if let cielon_doc::MessagePart::Text { text, .. } = part {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                chunks.push(trimmed);
            }
        }
    }
    if chunks.is_empty() {
        return String::new();
    }
    truncate_chars(&chunks.join(" "), max_chars)
}

fn build_fork_handoff_summary(
    source_title: &str,
    at_message_id: Option<&str>,
    entries: &[cielon_doc::SessionMessageEntry],
) -> String {
    const MAX_TURNS: usize = 16;
    const MAX_TOTAL_CHARS: usize = 4000;
    const MAX_TURN_CHARS: usize = 360;

    let mut header = format!("Forked from session \"{source_title}\"");
    if let Some(id) = at_message_id {
        header.push_str(&format!(" (at message {id})"));
    }

    let lines: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            let excerpt = entry_text_excerpt(entry, MAX_TURN_CHARS);
            if excerpt.is_empty() {
                return None;
            }
            let speaker = match entry.role {
                cielon_doc::MessageRole::User => {
                    match entry
                        .author_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(name) => format!("User ({name})"),
                        None => "User".to_string(),
                    }
                }
                cielon_doc::MessageRole::Assistant => "Assistant".to_string(),
                cielon_doc::MessageRole::System => return None,
            };
            Some(format!("- {speaker}: {excerpt}"))
        })
        .collect();

    if lines.is_empty() {
        return header;
    }

    let skipped = lines.len().saturating_sub(MAX_TURNS);
    let tail = &lines[skipped..];
    let mut out = header;
    if skipped > 0 {
        out.push_str(&format!("\n[Earlier turns omitted: {skipped}]"));
    }
    for line in tail {
        if out.chars().count() + line.chars().count() + 1 > MAX_TOTAL_CHARS {
            break;
        }
        out.push('\n');
        out.push_str(line);
    }
    out
}

fn forwardable(method: &str) -> bool {
    if voice_remote::handles(method) {
        return true;
    }
    matches!(
        method,
        methods::FORK_SIDE_CHAT
            | methods::LIST_HARNESSES
            | methods::LIST_ACP_REGISTRY
            | methods::ADD_ACP_AGENT
            | methods::REMOVE_ACP_AGENT
            | methods::GET_ACP_AGENT_ENV
            | methods::SET_ACP_AGENT_ENV
            | methods::GET_ACP_AGENT_SIGN_IN
            | methods::SIGN_OUT_ACP_AGENT
            | methods::SET_ACP_AGENT_KEY
            | methods::ADD_OWN_AGENT
            | methods::INSTALL_HARNESS
            | methods::CANCEL_INSTALL
            | methods::GET_TITLE_SETTINGS
            | methods::SET_TITLE_SETTINGS
            | methods::GET_COMMIT_CREDIT
            | methods::SET_COMMIT_CREDIT
            | methods::GET_ASYNC_DELEGATION
            | methods::SET_ASYNC_DELEGATION
            | methods::GET_NATIVE_SUBAGENTS
            | methods::SET_NATIVE_SUBAGENTS
            | methods::GET_CODE_MODE
            | methods::SET_CODE_MODE
            | methods::GET_ZERON_MCP_ONLY
            | methods::SET_ZERON_MCP_ONLY
            | methods::SET_HARNESS_ENABLED
            | methods::LIST_MODELS
            | methods::LIST_SKILLS
            | methods::LIST_COMMANDS
            | methods::QUEUE_COMMAND
            | methods::TAKE_PROJECT_ACTION_SETUP
            | methods::WATCH_DOC_MESSAGES
            | methods::WATCH_QUEUE
            | methods::QUEUE_MESSAGE
            | methods::UPDATE_QUEUED_MESSAGE
            | methods::BEGIN_QUEUED_MESSAGE_EDIT
            | methods::RENEW_QUEUED_MESSAGE_EDIT
            | methods::FINISH_QUEUED_MESSAGE_EDIT
            | methods::MOVE_QUEUED_MESSAGE
            | methods::REMOVE_QUEUED_MESSAGE
            | methods::SEND_QUEUED_MESSAGE_NOW
            | methods::STEER_QUEUED_MESSAGE_NOW
            | methods::LIST_REPOS
            | methods::ADD_REPO
            | methods::CLONE_REPO
            | methods::LIST_GITHUB_REPOS
            | methods::CREATE_REPO
            | methods::LIST_BRANCHES
            | methods::LIST_REFS
            | methods::LIST_GIT_HISTORY
            | methods::SEARCH_GIT_HISTORY
            | methods::RESOLVE_GIT_AVATARS
            | methods::FETCH_ALL
            | methods::SWITCH_REF
            | methods::LIST_FOLDERS
            | methods::GET_WORKTREE_SETTINGS
            | methods::SET_WORKTREE_SETTINGS
            | methods::LIST_DRIVES
            | methods::SEARCH_HOME_FOLDERS
            | methods::RELEASE_HOME_FOLDER_SEARCH
            | methods::SEARCH_FILES
            | methods::LIST_WORKSPACE_DIRECTORY
            | methods::SEARCH_WORKSPACE_FILES
            | methods::WARM_WORKSPACE_SEARCH
            | methods::SEARCH_WORKSPACE_CONTENT
            | methods::READ_WORKSPACE_IMAGE
            | methods::READ_WORKSPACE_FILE
            | methods::DELETE_WORKSPACE_ENTRY
            | methods::MOVE_WORKSPACE_ENTRY
            | methods::CREATE_WORKSPACE_ENTRY
            | methods::WRITE_WORKSPACE_FILE
            | methods::WATCH_WORKSPACE_FILES
            | methods::CREATE_WORKTREE
            | methods::DELETE_WORKTREE
            | methods::LIST_PROJECT_ACTIONS
            | methods::UPSERT_PROJECT_ACTION
            | methods::DELETE_PROJECT_ACTION
            | methods::RUN_PROJECT_ACTION
            | methods::STOP_BACKGROUND_TASK
            | methods::READ_BACKGROUND_TASK_OUTPUT
            | methods::STOP_WAITING
            | methods::LIST_DELEGATED_TASKS
            | methods::ROUTE_TO_NAVIGATOR
            | methods::DISPATCH_FLEET_ROLE
            | methods::WATCH_CHECKOUT_DIFFS
            | methods::WATCH_WORKSPACE_GIT_STATUS
            | methods::WATCH_CHECKOUT_CHANGE_REQUEST
            | methods::LIST_CHANGE_REQUEST_PAGE
            | methods::GET_CHANGE_REQUEST_REPOSITORY
            | methods::GET_CHANGE_REQUEST
            | methods::GET_CHANGE_REQUEST_DIFF
            | methods::POST_CHANGE_REQUEST_COMMENT
            | methods::POST_CHANGE_REQUEST_REVIEW_COMMENT
            | methods::REPLY_CHANGE_REQUEST_THREAD
            | methods::RESOLVE_CHANGE_REQUEST_THREAD
            | methods::GET_CHECKOUT_DIFF
            | methods::DISCARD_WORKING_TREE
            | methods::GET_CHECKOUT_FILE_DIFF_TEXT
            | methods::OPEN_TERMINAL
            | methods::SUBSCRIBE_TERMINAL
            | methods::WRITE_TERMINAL
            | methods::RESIZE_TERMINAL
            | methods::CLOSE_TERMINAL
            | methods::TERMINAL_STATUS
            | methods::RUN_COMMAND
            | methods::READ_COMMAND_OUTPUT
            | methods::STOP_COMMAND
            | methods::LIST_BACKGROUND_COMMANDS
            | methods::WATCH_BACKGROUND_COMMANDS
            | methods::LIST_AGENT_ACCOUNTS
            | methods::ACTIVATE_AGENT_ACCOUNT
            | methods::FORGET_AGENT_ACCOUNT
            | methods::RENAME_AGENT_ACCOUNT
            | methods::ADD_AGENT_API_KEY
            | methods::START_AGENT_LOGIN
            | methods::COMPLETE_AGENT_LOGIN
            | methods::POLL_AGENT_LOGIN
            | methods::CANCEL_AGENT_LOGIN
            | methods::RELAY_AGENT_LOGIN_CALLBACK
            | methods::CONSUME_CODEX_RESET_CREDIT
            | methods::UPLOAD_CHUNK
            | methods::UPLOAD_COMMIT
            | methods::READ_ATTACHMENT_CHUNK
            | methods::READ_CHAT_IMAGE_CHUNK
            | methods::READ_TOOL_OUTPUT
            | methods::UPDATE_STATUS
            | methods::APPLY_UPDATE
            | methods::WATCH_HARNESS_UPDATES
            | methods::CHECK_HARNESS_UPDATES
            | methods::APPLY_HARNESS_UPDATE
            | methods::CANCEL_HARNESS_UPDATE
            | methods::DISMISS_HARNESS_UPDATE
            | methods::SET_HARNESS_UPDATE_POLICY
            | methods::LIST_PLUGINS
            | methods::WATCH_PLUGINS
            | methods::REVIEW_PLUGIN
            | methods::DECIDE_PLUGIN
            | methods::SET_PLUGIN_OFF
            | methods::REMOVE_PLUGIN
            | methods::INSTALL_PLUGIN
            | methods::STAGE_PLUGIN_PACKAGE
            | methods::CHECK_PLUGIN_UPDATES
            | methods::UPDATE_PLUGIN
            | methods::PLUGIN_STATUS
            | methods::LIST_MCP_SERVERS
            | methods::WATCH_MCP_SERVERS
            | methods::REFRESH_MCP_SERVERS
    )
}

fn is_stream_method(method: &str) -> bool {
    if method == methods::OWN_VOICE_V2 {
        return true;
    }
    matches!(
        method,
        methods::WATCH_DOC_MESSAGES
            | methods::WATCH_QUEUE
            | methods::SUBSCRIBE_TERMINAL
            | methods::WATCH_BACKGROUND_COMMANDS
            | methods::WATCH_CHECKOUT_DIFFS
            | methods::WATCH_WORKSPACE_GIT_STATUS
            | methods::WATCH_CHECKOUT_CHANGE_REQUEST
            | methods::WATCH_WORKSPACE_FILES
            | methods::UPDATE_STATUS
            | methods::WATCH_HARNESS_UPDATES
            | methods::WATCH_PLUGINS
            | methods::WATCH_MCP_SERVERS
            | methods::WATCH_SHARED_CHATS
            | methods::WATCH_ORG_INBOX
            | methods::WATCH_CHAT_PRESENCE
            | methods::WATCH_CHAT_COMMENTS
            | methods::WATCH_CHAT_REACTIONS
            | methods::WATCH_CHAT_PROPOSALS
            | methods::WATCH_CHAT_CONTROL_GRANTS
    )
}

fn classify_comments_fetch_error(
    err: &crate::EngineError,
) -> (cielon_proto::SubscriptionState, String) {
    let msg = err.to_string();
    match err {
        crate::EngineError::PermissionDenied(_)
        | crate::EngineError::Token(cielon_rpc::TokenError::SignedOut) => {
            (cielon_proto::SubscriptionState::Failed, msg)
        }
        crate::EngineError::Token(cielon_rpc::TokenError::TemporarilyUnavailable(_)) => {
            (cielon_proto::SubscriptionState::Disconnected, msg)
        }
        _ => {
            let lower = msg.to_ascii_lowercase();
            if lower.contains("unauthorized")
                || lower.contains("forbidden")
                || lower.contains("not_found")
                || lower.contains("not found")
                || lower.contains("signed out")
                || lower.contains("access denied")
                || lower.contains("revoked")
                || lower.contains("http 401")
                || lower.contains("http 403")
                || lower.contains("http 404")
                || lower.contains("http 410")
            {
                (cielon_proto::SubscriptionState::Failed, msg)
            } else {
                (cielon_proto::SubscriptionState::Disconnected, msg)
            }
        }
    }
}

fn chat_presence_stream(
    handle: std::sync::Arc<crate::ChatDocHandle>,
    has_edge: bool,
) -> BoxStream<'static, serde_json::Value> {
    fn build_snapshot(
        handle: &crate::ChatDocHandle,
        has_edge: bool,
    ) -> cielon_proto::PresenceFeedSnapshot {
        let (state, error) = if !has_edge {
            (cielon_proto::SubscriptionState::Ready, None)
        } else {
            handle.chat2_connection_state()
        };
        cielon_proto::PresenceFeedSnapshot {
            state,
            chat_id: handle.chat_id().to_string(),
            presence: handle.chat2_presence_snapshot(),
            error,
        }
    }

    enum Step {
        Init,
        Live(Option<tokio::sync::broadcast::Receiver<cielon_sync::ChatEvent>>),
    }
    futures::stream::unfold(
        (
            handle,
            Step::Init,
            None::<cielon_proto::PresenceFeedSnapshot>,
        ),
        move |(handle, mut step, mut last)| async move {
            loop {
                match step {
                    Step::Init => {
                        let rx = handle.subscribe_chat2_events();
                        let initial = build_snapshot(&handle, has_edge);
                        last = Some(initial.clone());
                        step = Step::Live(rx);
                        let val = serde_json::to_value(&initial).ok()?;
                        return Some((val, (handle, step, last)));
                    }
                    Step::Live(None) => {
                        let rx = handle.wait_chat2_events().await;
                        let current = build_snapshot(&handle, has_edge);
                        step = Step::Live(Some(rx));
                        if last.as_ref() != Some(&current) {
                            last = Some(current.clone());
                            let val = serde_json::to_value(&current).ok()?;
                            return Some((val, (handle, step, last)));
                        }
                    }
                    Step::Live(Some(mut rx)) => match rx.recv().await {
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let current = build_snapshot(&handle, has_edge);
                            step = Step::Live(Some(rx));
                            if last.as_ref() != Some(&current) {
                                last = Some(current.clone());
                                let val = serde_json::to_value(&current).ok()?;
                                return Some((val, (handle, step, last)));
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            step = Step::Live(None);
                            let current = build_snapshot(&handle, has_edge);
                            if last.as_ref() != Some(&current) {
                                last = Some(current.clone());
                                let val = serde_json::to_value(&current).ok()?;
                                return Some((val, (handle, step, last)));
                            }
                        }
                    },
                }
            }
        },
    )
    .boxed()
}

fn chat_comments_stream(
    handle: std::sync::Arc<crate::ChatDocHandle>,
    org_sync: crate::org_sync::OrgSync,
    initial_head: u64,
    initial_comments: Vec<cielon_proto::SessionComment>,
    initial_state: cielon_proto::SubscriptionState,
    initial_error: Option<String>,
    initial_synced: bool,
) -> BoxStream<'static, serde_json::Value> {
    use std::collections::HashMap;
    use cielon_proto::{CommentsFeedSnapshot, SubscriptionState};
    use cielon_sync::ChatEvent;

    fn sorted_comments(
        map: &HashMap<String, cielon_proto::SessionComment>,
    ) -> Vec<cielon_proto::SessionComment> {
        let mut out: Vec<_> = map.values().cloned().collect();
        out.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        out
    }

    fn merge_comment_into(
        map: &mut HashMap<String, cielon_proto::SessionComment>,
        comment: cielon_proto::SessionComment,
    ) {
        if let Some(merged) = cielon_proto::merge_session_comment(map.get(&comment.id), comment) {
            map.insert(merged.id.clone(), merged);
        }
    }

    struct State {
        handle: std::sync::Arc<crate::ChatDocHandle>,
        local_updates: tokio::sync::broadcast::Receiver<(String, cielon_proto::SessionComment)>,
        ws_events: Option<tokio::sync::broadcast::Receiver<ChatEvent>>,
        comments: HashMap<String, cielon_proto::SessionComment>,
        head_seq: u64,
        reconciled_seq: u64,
        state: SubscriptionState,
        error: Option<String>,
        synced: bool,
        ws_connected: bool,
        last_emitted: Option<CommentsFeedSnapshot>,
        emitted_init: bool,
    }

    let mut comments = HashMap::new();
    let mut head_seq = initial_head;
    let mut reconciled_seq = if initial_synced { initial_head } else { 0 };
    for comment in initial_comments {
        let wm = comment.watermark();
        head_seq = head_seq.max(wm);
        if initial_synced {
            reconciled_seq = reconciled_seq.max(wm);
        }
        merge_comment_into(&mut comments, comment);
    }
    let (client_head, client_comments) = handle.chat2_comments_snapshot();
    let client_reconciled = handle.chat2_comments_reconciled_seq();
    head_seq = head_seq.max(client_head);
    reconciled_seq = reconciled_seq.max(client_reconciled);
    for comment in client_comments {
        head_seq = head_seq.max(comment.watermark());
        merge_comment_into(&mut comments, comment);
    }

    let ws_events = handle.subscribe_chat2_events();
    let (conn_state, conn_err) = handle.chat2_connection_state();
    let ws_connected = ws_events.is_some() && conn_state == SubscriptionState::Ready;
    let (mut state, mut error, mut synced) = (initial_state, initial_error, initial_synced);
    if ws_events.is_some() && conn_state == SubscriptionState::Failed {
        state = SubscriptionState::Failed;
        error = conn_err;
        synced = false;
    }
    let local_updates = org_sync.subscribe_comment_updates();

    futures::stream::unfold(
        State {
            handle,
            local_updates,
            ws_events,
            comments,
            head_seq,
            reconciled_seq,
            state,
            error,
            synced,
            ws_connected,
            last_emitted: None,
            emitted_init: false,
        },
        |mut st| async move {
            loop {
                if !st.emitted_init {
                    st.emitted_init = true;
                    let snapshot = CommentsFeedSnapshot {
                        state: st.state,
                        chat_id: st.handle.chat_id().to_string(),
                        comments: sorted_comments(&st.comments),
                        error: st.error.clone(),
                    };
                    st.last_emitted = Some(snapshot.clone());
                    if st.ws_connected {
                        st.handle.chat2_request_comments(if st.synced {
                            st.reconciled_seq
                        } else {
                            0
                        });
                    }
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }

                enum Wake {
                    Ws(Result<ChatEvent, tokio::sync::broadcast::error::RecvError>),
                    Attached(tokio::sync::broadcast::Receiver<ChatEvent>),
                    Local(
                        Result<
                            (String, cielon_proto::SessionComment),
                            tokio::sync::broadcast::error::RecvError,
                        >,
                    ),
                }

                let wake = match st.ws_events.as_mut() {
                    Some(rx) => tokio::select! {
                        ev = rx.recv() => Wake::Ws(ev),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                    },
                    None => tokio::select! {
                        rx = st.handle.wait_chat2_events() => Wake::Attached(rx),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                    },
                };

                match wake {
                    Wake::Attached(rx) => {
                        st.ws_events = Some(rx);
                        if st.synced {
                            let seed: Vec<_> = st.comments.values().cloned().collect();
                            st.handle
                                .chat2_merge_reconciled_comments(st.reconciled_seq, seed);
                        }
                        let (conn_state, conn_err) = st.handle.chat2_connection_state();
                        if conn_state == SubscriptionState::Ready {
                            st.ws_connected = true;
                            st.handle.chat2_request_comments(if st.synced {
                                st.reconciled_seq
                            } else {
                                0
                            });
                        } else if conn_state == SubscriptionState::Failed {
                            st.state = SubscriptionState::Failed;
                            st.error = conn_err;
                            st.synced = false;
                        }
                        let (ch, client_comments) = st.handle.chat2_comments_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_comments_reconciled_seq());
                        for c in client_comments {
                            st.head_seq = st.head_seq.max(c.watermark());
                            merge_comment_into(&mut st.comments, c);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::CommentEvent { comment, .. })) => {
                        let wm = comment.watermark();
                        st.head_seq = st.head_seq.max(wm);
                        merge_comment_into(&mut st.comments, comment);
                        if st.synced {
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            st.state = SubscriptionState::Ready;
                            st.error = None;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::CommentsSync { head_seq, comments })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        st.reconciled_seq = st.reconciled_seq.max(head_seq);
                        for c in comments {
                            let wm = c.watermark();
                            st.head_seq = st.head_seq.max(wm);
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            merge_comment_into(&mut st.comments, c);
                        }
                        st.synced = true;
                        st.state = SubscriptionState::Ready;
                        st.error = None;
                    }
                    Wake::Ws(Ok(ChatEvent::CommentsCached { head_seq, comments })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        for c in comments {
                            st.head_seq = st.head_seq.max(c.watermark());
                            merge_comment_into(&mut st.comments, c);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::Connected)) => {
                        st.ws_connected = true;
                        st.handle.chat2_request_comments(if st.synced {
                            st.reconciled_seq
                        } else {
                            0
                        });
                        continue;
                    }
                    Wake::Ws(Ok(ChatEvent::Disconnected)) => {
                        if st.ws_connected {
                            st.state = SubscriptionState::Disconnected;
                            st.error = st
                                .handle
                                .chat2_connection_state()
                                .1
                                .or_else(|| Some("disconnected".into()));
                        } else {
                            continue;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::StateChanged { state, error })) => match state {
                        SubscriptionState::Failed => {
                            st.state = SubscriptionState::Failed;
                            st.error = error;
                            st.synced = false;
                        }
                        SubscriptionState::Disconnected if st.ws_connected => {
                            st.state = SubscriptionState::Disconnected;
                            st.error = error.or_else(|| Some("disconnected".into()));
                        }
                        _ => continue,
                    },
                    Wake::Ws(Ok(_)) => continue,
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        let (ch, client_comments) = st.handle.chat2_comments_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_comments_reconciled_seq());
                        for c in client_comments {
                            st.head_seq = st.head_seq.max(c.watermark());
                            merge_comment_into(&mut st.comments, c);
                        }
                        if st.ws_connected {
                            st.handle.chat2_request_comments(if st.synced {
                                st.reconciled_seq
                            } else {
                                0
                            });
                        }
                    }
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        st.ws_events = None;
                        continue;
                    }
                    Wake::Local(Ok((chat_id, comment))) => {
                        if chat_id != st.handle.chat_id() {
                            continue;
                        }
                        st.head_seq = st.head_seq.max(comment.watermark());
                        merge_comment_into(&mut st.comments, comment);
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        continue;
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        return None;
                    }
                }

                let snapshot = CommentsFeedSnapshot {
                    state: st.state,
                    chat_id: st.handle.chat_id().to_string(),
                    comments: sorted_comments(&st.comments),
                    error: st.error.clone(),
                };
                if st.last_emitted.as_ref() != Some(&snapshot) {
                    st.last_emitted = Some(snapshot.clone());
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }
            }
        },
    )
    .boxed()
}

fn chat_reactions_stream(
    handle: std::sync::Arc<crate::ChatDocHandle>,
    org_sync: crate::org_sync::OrgSync,
    initial_head: u64,
    initial_reactions: Vec<cielon_proto::MessageReaction>,
    initial_state: cielon_proto::SubscriptionState,
    initial_error: Option<String>,
    initial_synced: bool,
) -> BoxStream<'static, serde_json::Value> {
    use std::collections::HashMap;
    use cielon_proto::{MessageReaction, ReactionsFeedSnapshot, SubscriptionState};
    use cielon_sync::ChatEvent;

    fn sorted_reactions(
        map: &HashMap<(String, String, String), MessageReaction>,
    ) -> Vec<MessageReaction> {
        let mut out: Vec<_> = map.values().cloned().collect();
        out.sort_by(|a, b| {
            a.seq
                .cmp(&b.seq)
                .then_with(|| a.message_id.cmp(&b.message_id))
                .then_with(|| a.user_id.cmp(&b.user_id))
                .then_with(|| a.emoji.cmp(&b.emoji))
        });
        out
    }

    fn merge_reaction_into(
        map: &mut HashMap<(String, String, String), MessageReaction>,
        reaction: MessageReaction,
    ) {
        let key = reaction.key();
        if let Some(merged) = cielon_proto::merge_message_reaction(map.get(&key), reaction) {
            map.insert(key, merged);
        }
    }

    struct State {
        handle: std::sync::Arc<crate::ChatDocHandle>,
        local_updates: tokio::sync::broadcast::Receiver<(String, MessageReaction)>,
        ws_events: Option<tokio::sync::broadcast::Receiver<ChatEvent>>,
        reactions: HashMap<(String, String, String), MessageReaction>,
        head_seq: u64,
        reconciled_seq: u64,
        state: SubscriptionState,
        error: Option<String>,
        synced: bool,
        ws_connected: bool,
        last_emitted: Option<ReactionsFeedSnapshot>,
        emitted_init: bool,
    }

    let mut reactions = HashMap::new();
    let mut head_seq = initial_head;
    let mut reconciled_seq = if initial_synced { initial_head } else { 0 };
    for reaction in initial_reactions {
        let wm = reaction.watermark();
        head_seq = head_seq.max(wm);
        if initial_synced {
            reconciled_seq = reconciled_seq.max(wm);
        }
        merge_reaction_into(&mut reactions, reaction);
    }
    let (client_head, client_reactions) = handle.chat2_reactions_snapshot();
    let client_reconciled = handle.chat2_reactions_reconciled_seq();
    head_seq = head_seq.max(client_head);
    reconciled_seq = reconciled_seq.max(client_reconciled);
    for reaction in client_reactions {
        head_seq = head_seq.max(reaction.watermark());
        merge_reaction_into(&mut reactions, reaction);
    }

    let ws_events = handle.subscribe_chat2_events();
    let (conn_state, conn_err) = handle.chat2_connection_state();
    let ws_connected = ws_events.is_some() && conn_state == SubscriptionState::Ready;
    let (mut state, mut error, mut synced) = (initial_state, initial_error, initial_synced);
    if ws_events.is_some() && conn_state == SubscriptionState::Failed {
        state = SubscriptionState::Failed;
        error = conn_err;
        synced = false;
    }
    let local_updates = org_sync.subscribe_reaction_updates();

    futures::stream::unfold(
        State {
            handle,
            local_updates,
            ws_events,
            reactions,
            head_seq,
            reconciled_seq,
            state,
            error,
            synced,
            ws_connected,
            last_emitted: None,
            emitted_init: false,
        },
        |mut st| async move {
            loop {
                if !st.emitted_init {
                    st.emitted_init = true;
                    let snapshot = ReactionsFeedSnapshot {
                        state: st.state,
                        chat_id: st.handle.chat_id().to_string(),
                        reactions: sorted_reactions(&st.reactions),
                        error: st.error.clone(),
                    };
                    st.last_emitted = Some(snapshot.clone());
                    if st.ws_connected {
                        st.handle.chat2_request_reactions(if st.synced {
                            st.reconciled_seq
                        } else {
                            0
                        });
                    }
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }

                enum Wake {
                    Ws(Result<ChatEvent, tokio::sync::broadcast::error::RecvError>),
                    Attached(tokio::sync::broadcast::Receiver<ChatEvent>),
                    Local(
                        Result<
                            (String, MessageReaction),
                            tokio::sync::broadcast::error::RecvError,
                        >,
                    ),
                }

                let wake = match st.ws_events.as_mut() {
                    Some(rx) => tokio::select! {
                        ev = rx.recv() => Wake::Ws(ev),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                    },
                    None => tokio::select! {
                        rx = st.handle.wait_chat2_events() => Wake::Attached(rx),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                    },
                };

                match wake {
                    Wake::Attached(rx) => {
                        st.ws_events = Some(rx);
                        if st.synced {
                            let seed: Vec<_> = st.reactions.values().cloned().collect();
                            st.handle
                                .chat2_merge_reconciled_reactions(st.reconciled_seq, seed);
                        }
                        let (conn_state, conn_err) = st.handle.chat2_connection_state();
                        if conn_state == SubscriptionState::Ready {
                            st.ws_connected = true;
                            st.handle.chat2_request_reactions(if st.synced {
                                st.reconciled_seq
                            } else {
                                0
                            });
                        } else if conn_state == SubscriptionState::Failed {
                            st.state = SubscriptionState::Failed;
                            st.error = conn_err;
                            st.synced = false;
                        }
                        let (ch, client_reactions) = st.handle.chat2_reactions_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_reactions_reconciled_seq());
                        for r in client_reactions {
                            st.head_seq = st.head_seq.max(r.watermark());
                            merge_reaction_into(&mut st.reactions, r);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::ReactionEvent { reaction, .. })) => {
                        let wm = reaction.watermark();
                        st.head_seq = st.head_seq.max(wm);
                        merge_reaction_into(&mut st.reactions, reaction);
                        if st.synced {
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            st.state = SubscriptionState::Ready;
                            st.error = None;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::ReactionsSync { head_seq, reactions })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        st.reconciled_seq = st.reconciled_seq.max(head_seq);
                        for r in reactions {
                            let wm = r.watermark();
                            st.head_seq = st.head_seq.max(wm);
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            merge_reaction_into(&mut st.reactions, r);
                        }
                        st.synced = true;
                        st.state = SubscriptionState::Ready;
                        st.error = None;
                    }
                    Wake::Ws(Ok(ChatEvent::ReactionsCached { head_seq, reactions })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        for r in reactions {
                            st.head_seq = st.head_seq.max(r.watermark());
                            merge_reaction_into(&mut st.reactions, r);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::Connected)) => {
                        st.ws_connected = true;
                        st.handle.chat2_request_reactions(if st.synced {
                            st.reconciled_seq
                        } else {
                            0
                        });
                        continue;
                    }
                    Wake::Ws(Ok(ChatEvent::Disconnected)) => {
                        if st.ws_connected {
                            st.state = SubscriptionState::Disconnected;
                            st.error = st
                                .handle
                                .chat2_connection_state()
                                .1
                                .or_else(|| Some("disconnected".into()));
                        } else {
                            continue;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::StateChanged { state, error })) => match state {
                        SubscriptionState::Failed => {
                            st.state = SubscriptionState::Failed;
                            st.error = error;
                            st.synced = false;
                        }
                        SubscriptionState::Disconnected if st.ws_connected => {
                            st.state = SubscriptionState::Disconnected;
                            st.error = error.or_else(|| Some("disconnected".into()));
                        }
                        _ => continue,
                    },
                    Wake::Ws(Ok(_)) => continue,
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        let (ch, client_reactions) = st.handle.chat2_reactions_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_reactions_reconciled_seq());
                        for r in client_reactions {
                            st.head_seq = st.head_seq.max(r.watermark());
                            merge_reaction_into(&mut st.reactions, r);
                        }
                        if st.ws_connected {
                            st.handle.chat2_request_reactions(if st.synced {
                                st.reconciled_seq
                            } else {
                                0
                            });
                        }
                    }
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        st.ws_events = None;
                        continue;
                    }
                    Wake::Local(Ok((chat_id, reaction))) => {
                        if chat_id != st.handle.chat_id() {
                            continue;
                        }
                        st.head_seq = st.head_seq.max(reaction.watermark());
                        merge_reaction_into(&mut st.reactions, reaction);
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        continue;
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        return None;
                    }
                }

                let snapshot = ReactionsFeedSnapshot {
                    state: st.state,
                    chat_id: st.handle.chat_id().to_string(),
                    reactions: sorted_reactions(&st.reactions),
                    error: st.error.clone(),
                };
                if st.last_emitted.as_ref() != Some(&snapshot) {
                    st.last_emitted = Some(snapshot.clone());
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }
            }
        },
    )
    .boxed()
}

fn chat_proposals_stream(
    handle: std::sync::Arc<crate::ChatDocHandle>,
    org_sync: crate::org_sync::OrgSync,
    initial_head: u64,
    initial_room_head: u64,
    initial_proposals: Vec<cielon_proto::SessionProposal>,
    initial_state: cielon_proto::SubscriptionState,
    initial_error: Option<String>,
    initial_synced: bool,
) -> BoxStream<'static, serde_json::Value> {
    use std::collections::HashMap;
    use cielon_proto::{ProposalsFeedSnapshot, SessionProposal, SubscriptionState};
    use cielon_sync::ChatEvent;

    fn sorted_proposals(map: &HashMap<String, SessionProposal>) -> Vec<SessionProposal> {
        let mut out: Vec<_> = map.values().cloned().collect();
        out.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        out
    }

    fn merge_proposal_into(map: &mut HashMap<String, SessionProposal>, proposal: SessionProposal) {
        let id = proposal.id.clone();
        if let Some(merged) = cielon_proto::merge_session_proposal(map.get(&id), proposal) {
            map.insert(id, merged);
        }
    }

    struct State {
        handle: std::sync::Arc<crate::ChatDocHandle>,
        local_updates: tokio::sync::broadcast::Receiver<(String, SessionProposal, u64)>,
        ws_events: Option<tokio::sync::broadcast::Receiver<ChatEvent>>,
        proposals: HashMap<String, SessionProposal>,
        head_seq: u64,
        room_head_seq: u64,
        reconciled_seq: u64,
        state: SubscriptionState,
        error: Option<String>,
        synced: bool,
        ws_connected: bool,
        last_emitted: Option<ProposalsFeedSnapshot>,
        emitted_init: bool,
    }

    let mut proposals = HashMap::new();
    let mut head_seq = initial_head;
    let mut room_head_seq = initial_room_head.max(handle.chat2_room_head_seq());
    let mut reconciled_seq = if initial_synced { initial_head } else { 0 };
    for proposal in initial_proposals {
        let wm = proposal.watermark();
        head_seq = head_seq.max(wm);
        if initial_synced {
            reconciled_seq = reconciled_seq.max(wm);
        }
        merge_proposal_into(&mut proposals, proposal);
    }
    let (client_head, client_room_head, client_proposals) = handle.chat2_proposals_snapshot();
    let client_reconciled = handle.chat2_proposals_reconciled_seq();
    head_seq = head_seq.max(client_head);
    room_head_seq = room_head_seq.max(client_room_head);
    reconciled_seq = reconciled_seq.max(client_reconciled);
    for proposal in client_proposals {
        head_seq = head_seq.max(proposal.watermark());
        merge_proposal_into(&mut proposals, proposal);
    }

    let ws_events = handle.subscribe_chat2_events();
    let (conn_state, conn_err) = handle.chat2_connection_state();
    let ws_connected = ws_events.is_some() && conn_state == SubscriptionState::Ready;
    let (mut state, mut error, mut synced) = (initial_state, initial_error, initial_synced);
    if ws_events.is_some() && conn_state == SubscriptionState::Failed {
        state = SubscriptionState::Failed;
        error = conn_err;
        synced = false;
    }
    let local_updates = org_sync.subscribe_proposal_updates();

    futures::stream::unfold(
        State {
            handle,
            local_updates,
            ws_events,
            proposals,
            head_seq,
            room_head_seq,
            reconciled_seq,
            state,
            error,
            synced,
            ws_connected,
            last_emitted: None,
            emitted_init: false,
        },
        |mut st| async move {
            loop {
                if !st.emitted_init {
                    st.emitted_init = true;
                    st.room_head_seq = st.room_head_seq.max(st.handle.chat2_room_head_seq());
                    let snapshot = ProposalsFeedSnapshot {
                        state: st.state,
                        chat_id: st.handle.chat_id().to_string(),
                        proposals: sorted_proposals(&st.proposals),
                        current_room_head_seq: st.room_head_seq,
                        error: st.error.clone(),
                    };
                    st.last_emitted = Some(snapshot.clone());
                    if st.ws_connected {
                        st.handle.chat2_request_proposals(if st.synced {
                            st.reconciled_seq
                        } else {
                            0
                        });
                    }
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }

                enum Wake {
                    Ws(Result<ChatEvent, tokio::sync::broadcast::error::RecvError>),
                    Attached(tokio::sync::broadcast::Receiver<ChatEvent>),
                    Local(
                        Result<
                            (String, SessionProposal, u64),
                            tokio::sync::broadcast::error::RecvError,
                        >,
                    ),
                }

                let wake = match st.ws_events.as_mut() {
                    Some(rx) => tokio::select! {
                        ev = rx.recv() => Wake::Ws(ev),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                    },
                    None => tokio::select! {
                        rx = st.handle.wait_chat2_events() => Wake::Attached(rx),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                    },
                };

                match wake {
                    Wake::Attached(rx) => {
                        st.ws_events = Some(rx);
                        if st.synced {
                            let seed: Vec<_> = st.proposals.values().cloned().collect();
                            st.handle.chat2_merge_reconciled_proposals(
                                st.reconciled_seq,
                                st.room_head_seq,
                                seed,
                            );
                        }
                        let (conn_state, conn_err) = st.handle.chat2_connection_state();
                        if conn_state == SubscriptionState::Ready {
                            st.ws_connected = true;
                            st.handle.chat2_request_proposals(if st.synced {
                                st.reconciled_seq
                            } else {
                                0
                            });
                        } else if conn_state == SubscriptionState::Failed {
                            st.state = SubscriptionState::Failed;
                            st.error = conn_err;
                            st.synced = false;
                        }
                        let (ch, room_head, client_proposals) = st.handle.chat2_proposals_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        st.room_head_seq = st.room_head_seq.max(room_head);
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_proposals_reconciled_seq());
                        for p in client_proposals {
                            st.head_seq = st.head_seq.max(p.watermark());
                            merge_proposal_into(&mut st.proposals, p);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::ProposalEvent {
                        proposal,
                        current_room_head_seq,
                        ..
                    })) => {
                        let wm = proposal.watermark();
                        st.head_seq = st.head_seq.max(wm);
                        st.room_head_seq = st.room_head_seq.max(current_room_head_seq);
                        merge_proposal_into(&mut st.proposals, proposal);
                        if st.synced {
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            st.state = SubscriptionState::Ready;
                            st.error = None;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::ProposalsSync {
                        head_seq,
                        current_room_head_seq,
                        proposals,
                    })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        st.reconciled_seq = st.reconciled_seq.max(head_seq);
                        st.room_head_seq = st.room_head_seq.max(current_room_head_seq);
                        for p in proposals {
                            let wm = p.watermark();
                            st.head_seq = st.head_seq.max(wm);
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            merge_proposal_into(&mut st.proposals, p);
                        }
                        st.synced = true;
                        st.state = SubscriptionState::Ready;
                        st.error = None;
                    }
                    Wake::Ws(Ok(ChatEvent::ProposalsCached {
                        head_seq,
                        current_room_head_seq,
                        proposals,
                    })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        st.room_head_seq = st.room_head_seq.max(current_room_head_seq);
                        for p in proposals {
                            st.head_seq = st.head_seq.max(p.watermark());
                            merge_proposal_into(&mut st.proposals, p);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::CaughtUp { head_seq })) => {
                        st.room_head_seq = st.room_head_seq.max(head_seq);
                    }
                    Wake::Ws(Ok(ChatEvent::Applied)) => {
                        st.room_head_seq = st.room_head_seq.max(st.handle.chat2_room_head_seq());
                    }
                    Wake::Ws(Ok(ChatEvent::Connected)) => {
                        st.ws_connected = true;
                        st.handle.chat2_request_proposals(if st.synced {
                            st.reconciled_seq
                        } else {
                            0
                        });
                        continue;
                    }
                    Wake::Ws(Ok(ChatEvent::Disconnected)) => {
                        if st.ws_connected {
                            st.state = SubscriptionState::Disconnected;
                            st.error = st
                                .handle
                                .chat2_connection_state()
                                .1
                                .or_else(|| Some("disconnected".into()));
                        } else {
                            continue;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::StateChanged { state, error })) => match state {
                        SubscriptionState::Failed => {
                            st.state = SubscriptionState::Failed;
                            st.error = error;
                            st.synced = false;
                        }
                        SubscriptionState::Disconnected if st.ws_connected => {
                            st.state = SubscriptionState::Disconnected;
                            st.error = error.or_else(|| Some("disconnected".into()));
                        }
                        _ => continue,
                    },
                    Wake::Ws(Ok(_)) => continue,
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        let (ch, room_head, client_proposals) = st.handle.chat2_proposals_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        st.room_head_seq = st.room_head_seq.max(room_head);
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_proposals_reconciled_seq());
                        for p in client_proposals {
                            st.head_seq = st.head_seq.max(p.watermark());
                            merge_proposal_into(&mut st.proposals, p);
                        }
                        if st.ws_connected {
                            st.handle.chat2_request_proposals(if st.synced {
                                st.reconciled_seq
                            } else {
                                0
                            });
                        }
                    }
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        st.ws_events = None;
                        continue;
                    }
                    Wake::Local(Ok((chat_id, proposal, room_head))) => {
                        if chat_id != st.handle.chat_id() {
                            continue;
                        }
                        st.head_seq = st.head_seq.max(proposal.watermark());
                        st.room_head_seq = st.room_head_seq.max(room_head);
                        merge_proposal_into(&mut st.proposals, proposal);
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        continue;
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        return None;
                    }
                }

                st.room_head_seq = st.room_head_seq.max(st.handle.chat2_room_head_seq());
                let snapshot = ProposalsFeedSnapshot {
                    state: st.state,
                    chat_id: st.handle.chat_id().to_string(),
                    proposals: sorted_proposals(&st.proposals),
                    current_room_head_seq: st.room_head_seq,
                    error: st.error.clone(),
                };
                if st.last_emitted.as_ref() != Some(&snapshot) {
                    st.last_emitted = Some(snapshot.clone());
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }
            }
        },
    )
    .boxed()
}

fn chat_control_grants_stream(
    handle: std::sync::Arc<crate::ChatDocHandle>,
    org_sync: crate::org_sync::OrgSync,
    initial_head: u64,
    initial_supports: bool,
    initial_grants: Vec<cielon_proto::ControlGrant>,
    initial_state: cielon_proto::SubscriptionState,
    initial_error: Option<String>,
    initial_synced: bool,
) -> BoxStream<'static, serde_json::Value> {
    use std::collections::HashMap;
    use cielon_proto::{ControlGrant, ControlGrantsFeedSnapshot, ShareRole, SubscriptionState};
    use cielon_sync::ChatEvent;

    fn sorted_grants(map: &HashMap<String, ControlGrant>) -> Vec<ControlGrant> {
        let mut out: Vec<_> = map.values().cloned().collect();
        out.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        out
    }

    fn merge_grant_into(map: &mut HashMap<String, ControlGrant>, grant: ControlGrant) {
        let id = grant.id.clone();
        if let Some(merged) = cielon_proto::merge_control_grant(map.get(&id), grant) {
            map.insert(id, merged);
        }
    }

    fn current_now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn next_expiry_instant(
        grants: &HashMap<String, ControlGrant>,
    ) -> Option<tokio::time::Instant> {
        let now = current_now_ms();
        let earliest_ms = grants
            .values()
            .filter(|g| g.is_active_at(now))
            .filter_map(|g| g.expires_at)
            .min()?;
        let wait_ms = earliest_ms.saturating_sub(now).saturating_add(1).max(1) as u64;
        Some(tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms))
    }

    fn compute_active_grant(
        org_sync: &crate::org_sync::OrgSync,
        chat_id: &str,
        supports: bool,
        grants: &HashMap<String, ControlGrant>,
    ) -> Option<ControlGrant> {
        if !supports {
            return None;
        }
        let uid = org_sync.current_user_id()?;
        if let Some(share) = org_sync.share_for(chat_id)
            && (share.frozen
                || share.archived
                || share.role != ShareRole::Viewer
                || !share.supports_control_grants)
        {
            return None;
        }
        let now = current_now_ms();
        grants
            .values()
            .filter(|g| g.requester_user_id == uid && g.is_active_at(now))
            .max_by_key(|g| (g.watermark(), g.created_at))
            .cloned()
    }

    struct State {
        handle: std::sync::Arc<crate::ChatDocHandle>,
        org_sync: crate::org_sync::OrgSync,
        shares_rx: watch::Receiver<Vec<cielon_proto::ShareSummary>>,
        was_shared: bool,
        local_updates: tokio::sync::broadcast::Receiver<(String, ControlGrant)>,
        ws_events: Option<tokio::sync::broadcast::Receiver<ChatEvent>>,
        grants: HashMap<String, ControlGrant>,
        head_seq: u64,
        reconciled_seq: u64,
        supports_control_grants: bool,
        state: SubscriptionState,
        error: Option<String>,
        synced: bool,
        ws_connected: bool,
        last_emitted: Option<ControlGrantsFeedSnapshot>,
        emitted_init: bool,
    }

    fn request_sync_if_shared(st: &State) {
        if st.ws_connected && st.org_sync.share_for(st.handle.chat_id()).is_some() {
            let _ = st.handle.chat2_request_control_grants(if st.synced {
                st.reconciled_seq
            } else {
                0
            });
        }
    }

    let mut grants = HashMap::new();
    let mut head_seq = initial_head;
    let mut reconciled_seq = if initial_synced { initial_head } else { 0 };
    let initial_share = org_sync.share_for(handle.chat_id());
    let was_shared = initial_share.is_some();
    let share_supports = initial_share.is_some_and(|s| s.supports_control_grants);
    let mut supports_control_grants = initial_supports || share_supports;

    for grant in org_sync.cached_control_grants(handle.chat_id()) {
        head_seq = head_seq.max(grant.watermark());
        merge_grant_into(&mut grants, grant);
    }
    for grant in initial_grants {
        let wm = grant.watermark();
        head_seq = head_seq.max(wm);
        if initial_synced {
            reconciled_seq = reconciled_seq.max(wm);
        }
        merge_grant_into(&mut grants, grant);
    }
    let (client_head, client_supports, client_grants) = handle.chat2_control_grants_snapshot();
    let client_reconciled = handle.chat2_control_grants_reconciled_seq();
    head_seq = head_seq.max(client_head);
    reconciled_seq = reconciled_seq.max(client_reconciled);
    if let Some(sup) = client_supports {
        supports_control_grants = sup;
    }
    for grant in client_grants {
        head_seq = head_seq.max(grant.watermark());
        merge_grant_into(&mut grants, grant);
    }

    let ws_events = handle.subscribe_chat2_events();
    let (conn_state, conn_err) = handle.chat2_connection_state();
    let ws_connected = ws_events.is_some() && conn_state == SubscriptionState::Ready;
    let (mut state, mut error, mut synced) = (initial_state, initial_error, initial_synced);
    if ws_events.is_some() && conn_state == SubscriptionState::Failed {
        state = SubscriptionState::Failed;
        error = conn_err;
        synced = false;
    }
    let local_updates = org_sync.subscribe_control_grant_updates();
    let shares_rx = org_sync.watch_shares();

    futures::stream::unfold(
        State {
            handle,
            org_sync,
            shares_rx,
            was_shared,
            local_updates,
            ws_events,
            grants,
            head_seq,
            reconciled_seq,
            supports_control_grants,
            state,
            error,
            synced,
            ws_connected,
            last_emitted: None,
            emitted_init: false,
        },
        |mut st| async move {
            loop {
                if !st.emitted_init {
                    st.emitted_init = true;
                    let active_grant = compute_active_grant(
                        &st.org_sync,
                        st.handle.chat_id(),
                        st.supports_control_grants,
                        &st.grants,
                    );
                    st.handle.set_control_grant_writable(active_grant.is_some());
                    let snapshot = ControlGrantsFeedSnapshot {
                        state: st.state,
                        chat_id: st.handle.chat_id().to_string(),
                        grants: sorted_grants(&st.grants),
                        active_grant,
                        supports_control_grants: st.supports_control_grants,
                        error: st.error.clone(),
                    };
                    st.last_emitted = Some(snapshot.clone());
                    request_sync_if_shared(&st);
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }

                enum Wake {
                    Ws(Result<ChatEvent, tokio::sync::broadcast::error::RecvError>),
                    Attached(tokio::sync::broadcast::Receiver<ChatEvent>),
                    Local(
                        Result<(String, ControlGrant), tokio::sync::broadcast::error::RecvError>,
                    ),
                    Shares(Result<(), watch::error::RecvError>),
                    Expiry,
                }

                let expiry_at = next_expiry_instant(&st.grants);
                let expiry_sleep = async move {
                    match expiry_at {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                };
                let wake = match st.ws_events.as_mut() {
                    Some(rx) => tokio::select! {
                        ev = rx.recv() => Wake::Ws(ev),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                        ev = st.shares_rx.changed() => Wake::Shares(ev),
                        _ = expiry_sleep => Wake::Expiry,
                    },
                    None => tokio::select! {
                        rx = st.handle.wait_chat2_events() => Wake::Attached(rx),
                        ev = st.local_updates.recv() => Wake::Local(ev),
                        ev = st.shares_rx.changed() => Wake::Shares(ev),
                        _ = expiry_sleep => Wake::Expiry,
                    },
                };

                match wake {
                    Wake::Attached(rx) => {
                        st.ws_events = Some(rx);
                        if st.synced {
                            let seed: Vec<_> = st.grants.values().cloned().collect();
                            st.handle.chat2_merge_reconciled_control_grants(
                                st.reconciled_seq,
                                Some(st.supports_control_grants),
                                seed,
                            );
                        }
                        let (conn_state, conn_err) = st.handle.chat2_connection_state();
                        if conn_state == SubscriptionState::Ready {
                            st.ws_connected = true;
                            request_sync_if_shared(&st);
                        } else if conn_state == SubscriptionState::Failed {
                            st.state = SubscriptionState::Failed;
                            st.error = conn_err;
                            st.synced = false;
                        }
                        let (ch, sup, client_grants) = st.handle.chat2_control_grants_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        if let Some(s) = sup {
                            st.supports_control_grants = s;
                        }
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_control_grants_reconciled_seq());
                        for g in client_grants {
                            st.head_seq = st.head_seq.max(g.watermark());
                            merge_grant_into(&mut st.grants, g);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::ControlGrantEvent { grant, .. })) => {
                        let wm = grant.watermark();
                        st.head_seq = st.head_seq.max(wm);
                        st.org_sync
                            .record_control_grant_update(st.handle.chat_id(), grant.clone());
                        merge_grant_into(&mut st.grants, grant);
                        if st.synced {
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            st.state = SubscriptionState::Ready;
                            st.error = None;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::ControlGrantsSync {
                        head_seq,
                        supports_control_grants,
                        grants,
                    })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        st.reconciled_seq = st.reconciled_seq.max(head_seq);
                        if let Some(s) = supports_control_grants {
                            st.supports_control_grants = s;
                        }
                        for g in grants {
                            let wm = g.watermark();
                            st.head_seq = st.head_seq.max(wm);
                            st.reconciled_seq = st.reconciled_seq.max(wm);
                            st.org_sync
                                .record_control_grant_update(st.handle.chat_id(), g.clone());
                            merge_grant_into(&mut st.grants, g);
                        }
                        st.synced = true;
                        st.state = SubscriptionState::Ready;
                        st.error = None;
                    }
                    Wake::Ws(Ok(ChatEvent::ControlGrantsCached {
                        head_seq,
                        supports_control_grants,
                        grants,
                    })) => {
                        st.head_seq = st.head_seq.max(head_seq);
                        if let Some(s) = supports_control_grants {
                            st.supports_control_grants = s;
                        }
                        for g in grants {
                            st.head_seq = st.head_seq.max(g.watermark());
                            merge_grant_into(&mut st.grants, g);
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::Connected)) => {
                        st.ws_connected = true;
                        request_sync_if_shared(&st);
                        continue;
                    }
                    Wake::Ws(Ok(ChatEvent::Disconnected)) => {
                        if st.ws_connected {
                            st.state = SubscriptionState::Disconnected;
                            st.error = st
                                .handle
                                .chat2_connection_state()
                                .1
                                .or_else(|| Some("disconnected".into()));
                        } else {
                            continue;
                        }
                    }
                    Wake::Ws(Ok(ChatEvent::StateChanged { state, error })) => match state {
                        SubscriptionState::Failed => {
                            st.state = SubscriptionState::Failed;
                            st.error = error;
                            st.synced = false;
                        }
                        SubscriptionState::Disconnected if st.ws_connected => {
                            st.state = SubscriptionState::Disconnected;
                            st.error = error.or_else(|| Some("disconnected".into()));
                        }
                        _ => continue,
                    },
                    Wake::Ws(Ok(_)) => continue,
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        let (ch, sup, client_grants) = st.handle.chat2_control_grants_snapshot();
                        st.head_seq = st.head_seq.max(ch);
                        if let Some(s) = sup {
                            st.supports_control_grants = s;
                        }
                        st.reconciled_seq =
                            st.reconciled_seq.max(st.handle.chat2_control_grants_reconciled_seq());
                        for g in client_grants {
                            st.head_seq = st.head_seq.max(g.watermark());
                            merge_grant_into(&mut st.grants, g);
                        }
                        request_sync_if_shared(&st);
                    }
                    Wake::Ws(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        st.ws_events = None;
                        continue;
                    }
                    Wake::Local(Ok((chat_id, grant))) => {
                        if chat_id != st.handle.chat_id() {
                            continue;
                        }
                        st.head_seq = st.head_seq.max(grant.watermark());
                        merge_grant_into(&mut st.grants, grant);
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        continue;
                    }
                    Wake::Local(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                        return None;
                    }
                    Wake::Shares(Ok(())) => {
                        st.shares_rx.borrow_and_update();
                        match st.org_sync.share_for(st.handle.chat_id()) {
                            Some(share) => {
                                st.supports_control_grants = share.supports_control_grants;
                                if !st.was_shared {
                                    st.was_shared = true;
                                    st.synced = false;
                                    request_sync_if_shared(&st);
                                }
                            }
                            None => {
                                if st.was_shared {
                                    st.was_shared = false;
                                    st.synced = false;
                                    st.grants.clear();
                                    st.head_seq = 0;
                                    st.reconciled_seq = 0;
                                    st.supports_control_grants = false;
                                    st.state = SubscriptionState::Ready;
                                    st.error = None;
                                } else {
                                    continue;
                                }
                            }
                        }
                    }
                    Wake::Shares(Err(_)) => {
                        return None;
                    }
                    Wake::Expiry => {}
                }

                if let Some(share) = st.org_sync.share_for(st.handle.chat_id()) {
                    st.supports_control_grants = share.supports_control_grants;
                }
                let active_grant = compute_active_grant(
                    &st.org_sync,
                    st.handle.chat_id(),
                    st.supports_control_grants,
                    &st.grants,
                );
                st.handle.set_control_grant_writable(active_grant.is_some());
                let snapshot = ControlGrantsFeedSnapshot {
                    state: st.state,
                    chat_id: st.handle.chat_id().to_string(),
                    grants: sorted_grants(&st.grants),
                    active_grant,
                    supports_control_grants: st.supports_control_grants,
                    error: st.error.clone(),
                };
                if st.last_emitted.as_ref() != Some(&snapshot) {
                    st.last_emitted = Some(snapshot.clone());
                    let val = serde_json::to_value(&snapshot).ok()?;
                    return Some((val, st));
                }
            }
        },
    )
    .boxed()
}

fn shared_chats_stream(
    feed_rx: watch::Receiver<cielon_proto::SharesFeedSnapshot>,
    removal_rx: tokio::sync::broadcast::Receiver<crate::org_sync::ShareRemovalEvent>,
) -> BoxStream<'static, serde_json::Value> {
    futures::stream::unfold(
        (feed_rx, removal_rx, false, true),
        |(mut feed_rx, mut removal_rx, emitted, mut removal_open)| async move {
            if !emitted {
                let value = {
                    let borrowed = feed_rx.borrow_and_update();
                    serde_json::to_value(&*borrowed).ok()?
                };
                return Some((value, (feed_rx, removal_rx, true, removal_open)));
            }
            loop {
                tokio::select! {
                    biased;
                    ev = removal_rx.recv(), if removal_open => match ev {
                        Ok(removal) => {
                            if let Ok(value) = serde_json::to_value(&removal) {
                                return Some((value, (feed_rx, removal_rx, true, removal_open)));
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let value = {
                                let borrowed = feed_rx.borrow_and_update();
                                serde_json::to_value(&*borrowed).ok()?
                            };
                            return Some((value, (feed_rx, removal_rx, true, removal_open)));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                            removal_open = false;
                        }
                    },
                    changed = feed_rx.changed() => {
                        changed.ok()?;
                        let value = {
                            let borrowed = feed_rx.borrow_and_update();
                            serde_json::to_value(&*borrowed).ok()?
                        };
                        return Some((value, (feed_rx, removal_rx, true, removal_open)));
                    }
                }
            }
        },
    )
    .boxed()
}

fn watch_stream<T>(rx: watch::Receiver<T>) -> BoxStream<'static, serde_json::Value>
where
    T: serde::Serialize + Clone + Send + Sync + 'static,
{
    futures::stream::unfold((rx, false), |(mut rx, emitted)| async move {
        if emitted {
            rx.changed().await.ok()?;
        }
        let value = {
            let borrowed = rx.borrow_and_update();
            serde_json::to_value(&*borrowed).ok()?
        };
        Some((value, (rx, true)))
    })
    .boxed()
}

fn wants_changes(params: &serde_json::Value) -> bool {
    params.get("changes").and_then(|v| v.as_bool()).unwrap_or(false)
}

type SentRows = (Vec<String>, std::collections::HashMap<String, serde_json::Value>);

fn keyed_changes_stream<T>(rx: watch::Receiver<Vec<T>>, key: &'static str) -> BoxStream<'static, serde_json::Value>
where
    T: serde::Serialize + Send + Sync + 'static,
{
    futures::stream::unfold((rx, None::<SentRows>), move |(mut rx, mut last)| async move {
        loop {
            if last.is_some() {
                rx.changed().await.ok()?;
            }
            let rows: Vec<serde_json::Value> = {
                let borrowed = rx.borrow_and_update();
                borrowed.iter().filter_map(|row| serde_json::to_value(row).ok()).collect()
            };
            let (frame, sent) = keyed_frame(rows, key, last.take());
            last = Some(sent);
            if let Some(frame) = frame {
                return Some((frame, (rx, last)));
            }
        }
    })
    .boxed()
}

fn keyed_frame(rows: Vec<serde_json::Value>, key: &str, last: Option<SentRows>) -> (Option<serde_json::Value>, SentRows) {
    let keys: Vec<String> = rows
        .iter()
        .map(|row| row.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_owned())
        .collect();
    let Some((last_keys, mut last_rows)) = last else {
        let by_key = keys.iter().cloned().zip(rows.iter().cloned()).collect();
        return (Some(serde_json::Value::Array(rows)), (keys, by_key));
    };
    let mut changed = Vec::new();
    let mut now_rows = std::collections::HashMap::with_capacity(rows.len());
    for (k, row) in keys.iter().zip(rows) {
        if last_rows.remove(k).as_ref() != Some(&row) {
            changed.push(row.clone());
        }
        now_rows.insert(k.clone(), row);
    }
    let removed: Vec<&String> = last_keys.iter().filter(|k| !now_rows.contains_key(*k)).collect();
    let kept = last_keys.iter().filter(|k| now_rows.contains_key(*k));
    let was: std::collections::HashSet<&String> = last_keys.iter().collect();
    let added = keys.iter().filter(|k| !was.contains(k));
    let reordered = !kept.chain(added).eq(keys.iter());
    if changed.is_empty() && removed.is_empty() && !reordered {
        return (None, (keys, now_rows));
    }
    let mut frame = serde_json::json!({ "changed": changed, "removed": removed });
    if reordered {
        frame["order"] = serde_json::json!(keys);
    }
    (Some(frame), (keys, now_rows))
}

fn attach_forked_from(value: &mut serde_json::Value, doc: &cielon_doc::SessionDoc) {
    if let Some(origin) = doc.forked_from()
        && let Ok(v) = serde_json::to_value(&origin)
    {
        value["forkedFrom"] = v;
    }
}

fn doc_messages_stream(
    rx: watch::Receiver<crate::doc_host::TranscriptSnapshot>,
    doc: std::sync::Arc<cielon_doc::SessionDoc>,
    options: cielon_doc::DiffOptions,
) -> BoxStream<'static, serde_json::Value> {
    doc_messages_stream_from(rx, doc, options, None)
}

fn doc_messages_stream_from(
    rx: watch::Receiver<crate::doc_host::TranscriptSnapshot>,
    doc: std::sync::Arc<cielon_doc::SessionDoc>,
    options: cielon_doc::DiffOptions,
    start: Option<(crate::doc_host::TranscriptSnapshot, cielon_doc::TranscriptBaseline)>,
) -> BoxStream<'static, serde_json::Value> {
    use cielon_doc::transcript_delta::{TranscriptFrame, diff_transcript_with};
    let (prev, baseline) = match start {
        Some((snapshot, baseline)) => (Some(snapshot), baseline),
        None => (None, cielon_doc::TranscriptBaseline::default()),
    };
    let usage = prev.as_ref().map(|_| doc.context_usage());
    futures::stream::unfold(
        (rx, prev, doc, usage.flatten(), baseline),
        move |(mut rx, mut prev, doc, mut previous_usage, mut opening_baseline)| async move {
            loop {
                if prev.is_some() {
                    rx.changed().await.ok()?;
                }
                let current = rx.borrow_and_update().clone();
                let frame = match prev.as_ref() {
                    None => TranscriptFrame::reset(&current.entries),
                    Some(prev) => diff_transcript_with(&prev.entries, &current.entries, options),
                };
                let replay_baseline = match prev.as_ref() {
                    None => {
                        opening_baseline = cielon_doc::TranscriptBaseline::capture(&current.entries);
                        Some(opening_baseline.clone())
                    }
                    Some(prev)
                        if !std::sync::Arc::ptr_eq(
                            &prev.replay_baseline,
                            &current.replay_baseline,
                        ) =>
                    {
                        let mut baseline = (*current.replay_baseline).clone();
                        for (entry, parts) in &opening_baseline.entries {
                            let merged = baseline.entries.entry(entry.clone()).or_default();
                            for (part, &len) in parts {
                                let cutoff = merged.entry(part.clone()).or_default();
                                *cutoff = (*cutoff).max(len);
                            }
                        }
                        Some(baseline)
                    }
                    _ => None,
                };
                prev = Some(current);
                let usage = doc.context_usage();
                if frame.is_empty_delta() && usage == previous_usage && replay_baseline.is_none() {
                    continue;
                }
                previous_usage = usage;
                let mut value = serde_json::to_value(cielon_doc::TranscriptUpdate {
                    frame,
                    context_usage: usage,
                    replay_baseline,
                })
                .ok()?;
                attach_forked_from(&mut value, &doc);
                return Some((value, (rx, prev, doc, previous_usage, opening_baseline)));
            }
        },
    )
    .boxed()
}

async fn windowed_doc_messages_stream(
    host: crate::doc_host::DocHost,
    chat_id: String,
    window: cielon_doc::TranscriptWindow,
) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
    use cielon_doc::transcript_delta::{TranscriptFrame, diff_transcript};
    let (rx, doc) = tokio::task::spawn_blocking(move || {
        let handle = host.open(&chat_id)?;
        Ok::<_, crate::EngineError>((handle.watch_messages(), handle.doc_arc()))
    })
    .await
    .map_err(|e| RpcError::Failed(e.to_string()))?
    .map_err(|e| RpcError::Failed(e.to_string()))?;
    Ok(futures::stream::unfold(
        (rx, doc, window, None, None, None),
        |(mut rx, doc, window, mut prev, mut prev_info, mut prev_usage)| async move {
            loop {
                let prev_slice: Option<&Vec<std::sync::Arc<cielon_doc::SessionMessageEntry>>> =
                    prev.as_ref();
                if prev_slice.is_some() {
                    rx.changed().await.ok()?;
                }
                let current = rx.borrow_and_update().clone();
                let (slice, info) = window.apply(&current.entries);
                let frame = match prev.as_ref() {
                    None => TranscriptFrame::reset(slice),
                    Some(prev) => diff_transcript(prev, slice),
                };
                let usage = doc.context_usage();
                let unchanged = frame.is_empty_delta()
                    && prev_info.as_ref() == Some(&info)
                    && prev_usage == Some(usage);
                prev = Some(slice.to_vec());
                if unchanged {
                    continue;
                }
                let mut value = serde_json::to_value(cielon_doc::TranscriptUpdate {
                    frame,
                    context_usage: usage,
                    replay_baseline: None,
                })
                .ok()?;
                value["window"] = serde_json::to_value(&info).ok()?;
                attach_forked_from(&mut value, &doc);
                prev_info = Some(info);
                prev_usage = Some(usage);
                return Some((value, (rx, doc, window, prev, prev_info, prev_usage)));
            }
        },
    )
    .boxed())
}

const SINCE_TAIL_ENTRIES: usize = 48;
const SINCE_TAIL_PARTS: usize = 2_048;

async fn since_doc_messages_stream(
    host: crate::doc_host::DocHost,
    chat_id: String,
    options: cielon_doc::DiffOptions,
    known: Vec<(String, u64)>,
) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
    let (preview, handle, known) = match tokio::task::spawn_blocking(move || {
        let handle = host.open(&chat_id)?;
        let tail = match handle.transcript_is_long() {
            true => handle.doc().read_newest_entries(SINCE_TAIL_ENTRIES, SINCE_TAIL_PARTS)?,
            false => Vec::new(),
        };
        let (changed, holds) = cielon_doc::tail_since_known(&known, &tail);
        if changed.is_empty() {
            return since_stream(&handle, options, &known).map(Err);
        }
        let mut preview = serde_json::to_value(cielon_doc::TranscriptUpdate {
            frame: cielon_doc::TranscriptFrame::reset(&changed),
            context_usage: handle.doc().context_usage(),
            replay_baseline: Some(cielon_doc::TranscriptBaseline::capture(&changed)),
        })
        .map_err(|e| crate::EngineError::Other(e.to_string()))?;
        preview["historyPending"] = serde_json::Value::Bool(true);
        attach_forked_from(&mut preview, handle.doc());
        Ok::<_, crate::EngineError>(Ok((preview, handle, holds)))
    })
    .await
    .map_err(|e| RpcError::Failed(e.to_string()))?
    .map_err(|e| RpcError::Failed(e.to_string()))?
    {
        Ok(first) => first,
        Err(stream) => return Ok(stream),
    };
    let rest = futures::stream::once(async move {
        match tokio::task::spawn_blocking(move || since_stream(&handle, options, &known)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::warn!(%error, "transcript since failed");
                futures::stream::empty().boxed()
            }
            Err(error) => {
                tracing::warn!(%error, "transcript since failed");
                futures::stream::empty().boxed()
            }
        }
    })
    .flatten();
    Ok(futures::stream::once(async move { preview }).chain(rest).boxed())
}

fn since_stream(
    handle: &crate::doc_host::ChatDocHandle,
    options: cielon_doc::DiffOptions,
    known: &[(String, u64)],
) -> Result<BoxStream<'static, serde_json::Value>, crate::EngineError> {
    let (rx, doc, first, start) = {
        let rx = handle.watch_messages();
        handle.publish_messages();
        let current = rx.borrow().clone();
        let baseline = cielon_doc::TranscriptBaseline::capture(&current.entries);
        let frame = cielon_doc::delta_from_known(known, &current.entries);
        let sent = match &frame {
            cielon_doc::TranscriptFrame::Delta { upsert, .. } => {
                let entries: Vec<_> = upsert.iter().map(|u| u.entry.clone()).collect();
                cielon_doc::TranscriptBaseline::capture(&entries)
            }
            _ => baseline.clone(),
        };
        let mut first = serde_json::to_value(cielon_doc::TranscriptUpdate {
            frame,
            context_usage: handle.doc().context_usage(),
            replay_baseline: Some(sent),
        })
        .map_err(|e| crate::EngineError::Other(e.to_string()))?;
        first["since"] = serde_json::Value::Bool(true);
        first["orderSum"] = serde_json::json!(cielon_doc::order_sum(
            current.entries.iter().map(|e| e.id.as_str())
        ));
        attach_forked_from(&mut first, handle.doc());
        (rx, handle.doc_arc(), first, (current, baseline))
    };
    Ok(futures::stream::once(async move { first })
        .chain(doc_messages_stream_from(rx, doc, options, Some(start)))
        .boxed())
}

async fn opening_doc_messages_stream(
    host: crate::doc_host::DocHost,
    chat_id: String,
    options: cielon_doc::DiffOptions,
) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
    let (handle, preview) = tokio::task::spawn_blocking(move || {
        let handle = host.open(&chat_id)?;
        let entries = handle.doc().read_opening_tail(128)?;
        let mut preview = serde_json::to_value(cielon_doc::TranscriptUpdate {
            frame: cielon_doc::TranscriptFrame::reset(&entries),
            context_usage: handle.doc().context_usage(),
            replay_baseline: Some(cielon_doc::TranscriptBaseline::capture(&entries)),
        })
        .map_err(|e| crate::EngineError::Other(e.to_string()))?;
        preview["historyPending"] = serde_json::Value::Bool(true);
        attach_forked_from(&mut preview, handle.doc());
        Ok::<_, crate::EngineError>((handle, preview))
    })
    .await
    .map_err(|e| RpcError::Failed(e.to_string()))?
    .map_err(|e| RpcError::Failed(e.to_string()))?;
    let full = futures::stream::once(async move {
        match tokio::task::spawn_blocking(move || (handle.watch_messages(), handle.doc_arc())).await
        {
            Ok((rx, doc)) => doc_messages_stream(rx, doc, options),
            Err(error) => {
                tracing::warn!(%error, "transcript opening failed");
                futures::stream::empty().boxed()
            }
        }
    })
    .flatten();
    Ok(futures::stream::once(async move { preview })
        .chain(full)
        .boxed())
}

#[derive(Clone)]
pub struct AuthRpc {
    auth: Auth,
}

impl AuthRpc {
    pub fn new(auth: Auth) -> Self {
        Self { auth }
    }

    pub fn handles(method: &str) -> bool {
        matches!(
            method,
            methods::AUTH_STATUS
                | methods::SIGN_IN
                | methods::SIGN_IN_HEADLESS
                | methods::COMPLETE_SIGN_IN
                | methods::SIGN_OUT
                | methods::ACCESS_TOKEN
                | methods::STEP_UP
                | methods::DELETE_ACCOUNT
                | methods::DELETE_ORG
                | methods::LIST_ORGS
                | methods::CREATE_ORG
                | methods::SELECT_ORG
                | methods::NATIVE_IDENTITY
                | methods::UPDATE_LOCAL_PROFILE
                | methods::CREATE_NATIVE_TEAM
                | methods::REMOVE_LOCAL_TEAM
                | methods::SET_ACTIVE_WORKSPACE
                | methods::PREVIEW_TEAM_INVITE
                | methods::REDEEM_TEAM_INVITE
                | methods::CREATE_INVITE_LINK
                | methods::LIST_INVITE_LINKS
                | methods::REVOKE_INVITE_LINK
                | methods::LIST_JOIN_REQUESTS
                | methods::RESOLVE_JOIN_REQUEST
                | methods::LIST_NATIVE_DEVICES
                | methods::REVOKE_NATIVE_DEVICE
                | methods::EXPORT_RECOVERY_KEY
                | methods::RESTORE_RECOVERY_KEY
                | methods::START_DEVICE_PAIRING
                | methods::POLL_DEVICE_PAIRING
                | methods::APPROVE_DEVICE_PAIRING
                | methods::DENY_DEVICE_PAIRING
                | methods::REQUEST_DEVICE_PAIRING
                | methods::COMPLETE_DEVICE_PAIRING
                | methods::SYNC_TEAM_BOOKMARKS
        )
    }
}

#[async_trait]
impl RpcService for AuthRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        match method {
            methods::AUTH_STATUS => Ok(RpcReply::Stream(watch_stream(self.auth.watch_state()))),
            methods::SIGN_IN => {
                let options: crate::auth::SignInOptions = if params.is_null() {
                    Default::default()
                } else {
                    parse_params(params)?
                };
                let url = self
                    .auth
                    .start_sign_in_with(options)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "url": url }))
            }
            methods::ACCESS_TOKEN => {
                let (token, expires_at) = self
                    .auth
                    .access_token_with_expiry()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "token": token, "expiresAt": expires_at }))
            }
            methods::STEP_UP => {
                let url = self
                    .auth
                    .start_step_up()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "url": url }))
            }
            methods::DELETE_ACCOUNT => {
                #[derive(Deserialize)]
                struct P {
                    confirm: String,
                }
                let p: P = parse_params(params)?;
                match self.auth.delete_account(&p.confirm).await {
                    Ok(()) => RpcReply::value(&serde_json::json!({ "ok": true })),
                    Err(error) => {
                        let mut reply = serde_json::json!({
                            "ok": false,
                            "error": error.code(),
                            "message": error.to_string(),
                        });
                        if let crate::auth::DeleteAccountError::Refused { organization: Some(org), .. } = &error {
                            reply["organization"] = serde_json::json!(org);
                        }
                        RpcReply::value(&reply)
                    }
                }
            }
            methods::DELETE_ORG => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    organization_id: String,
                    confirm: String,
                }
                let p: P = parse_params(params)?;
                match self.auth.delete_org(&p.organization_id, &p.confirm).await {
                    Ok(()) => RpcReply::value(&serde_json::json!({ "ok": true })),
                    Err(error) => RpcReply::value(&serde_json::json!({
                        "ok": false,
                        "error": error.code(),
                        "message": error.to_string(),
                    })),
                }
            }
            methods::SIGN_IN_HEADLESS => {
                let url = self.auth.start_headless_sign_in();
                RpcReply::value(&serde_json::json!({ "url": url }))
            }
            methods::COMPLETE_SIGN_IN => {
                #[derive(Deserialize)]
                struct P {
                    code: String,
                }
                let p: P = parse_params(params)?;
                self.auth
                    .complete_sign_in(&p.code)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::SIGN_OUT => {
                self.auth.sign_out();
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::LIST_ORGS => {
                let orgs = self
                    .auth
                    .list_orgs()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "orgs": orgs }))
            }
            methods::CREATE_ORG => {
                #[derive(Deserialize)]
                struct P {
                    name: String,
                }
                let p: P = parse_params(params)?;
                self.auth
                    .create_org(&p.name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::SELECT_ORG => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    organization_id: String,
                }
                let p: P = parse_params(params)?;
                self.auth
                    .select_org(&p.organization_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::NATIVE_IDENTITY => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                let snapshot = self
                    .auth
                    .native_identity_snapshot()
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::UPDATE_LOCAL_PROFILE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    #[serde(default)]
                    display_name: Option<String>,
                    #[serde(default)]
                    title: Option<String>,
                }
                let p: P = parse_params(params)?;
                let profile = self
                    .auth
                    .update_local_profile(p.display_name, p.title)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&profile)
            }
            methods::CREATE_NATIVE_TEAM => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    name: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                    #[serde(default)]
                    server_secret: Option<String>,
                }
                let p: P = parse_params(params)?;
                let team = self
                    .auth
                    .create_native_team(
                        &p.name,
                        p.edge_url.as_deref(),
                        p.server_secret.as_deref(),
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let reg = self.auth.team_registry();
                RpcReply::value(&serde_json::json!({
                    "team": team,
                    "teams": reg.teams,
                    "activeWorkspace": reg.active_workspace,
                }))
            }
            methods::REMOVE_LOCAL_TEAM => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    org_id: String,
                }
                let p: P = parse_params(params)?;
                let reg = self
                    .auth
                    .remove_local_team(&p.org_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&reg)
            }
            methods::SET_ACTIVE_WORKSPACE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                let workspace: crate::identity::ActiveWorkspace = parse_params(params)?;
                let reg = self
                    .auth
                    .set_active_workspace(workspace)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&reg)
            }
            methods::PREVIEW_TEAM_INVITE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    input: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = parse_params(params)?;
                let preview = self
                    .auth
                    .preview_team_invite(&p.input, p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&preview)
            }
            methods::REDEEM_TEAM_INVITE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    input: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                    #[serde(default)]
                    display_name: Option<String>,
                }
                let p: P = parse_params(params)?;
                let result = self
                    .auth
                    .redeem_team_invite(&p.input, p.edge_url.as_deref(), p.display_name.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            methods::CREATE_INVITE_LINK => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                let org_id = params
                    .get("orgId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RpcError::BadParams("missing orgId".into()))?
                    .to_string();
                let edge_url = params
                    .get("edgeUrl")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let role = params
                    .get("role")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let expires_in_hours = match params.get("expiresInHours") {
                    None => None,
                    Some(serde_json::Value::Null) => Some(None),
                    Some(v) => Some(Some(
                        v.as_f64()
                            .ok_or_else(|| RpcError::BadParams("expiresInHours must be a number or null".into()))?,
                    )),
                };
                let max_uses = match params.get("maxUses") {
                    None => None,
                    Some(serde_json::Value::Null) => Some(None),
                    Some(v) => Some(Some(
                        v.as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .ok_or_else(|| RpcError::BadParams("maxUses must be a positive integer or null".into()))?,
                    )),
                };
                let require_approval = params
                    .get("requireApproval")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let created = self
                    .auth
                    .create_invite_link(
                        &org_id,
                        edge_url.as_deref(),
                        crate::native_client::CreateInviteLinkParams {
                            role,
                            expires_in_hours,
                            max_uses,
                            require_approval,
                        },
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&created)
            }
            methods::LIST_INVITE_LINKS => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    org_id: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = parse_params(params)?;
                let invites = self
                    .auth
                    .list_invite_links(&p.org_id, p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "invites": invites }))
            }
            methods::REVOKE_INVITE_LINK => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    org_id: String,
                    invite_id: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = parse_params(params)?;
                self.auth
                    .revoke_invite_link(&p.org_id, &p.invite_id, p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::LIST_JOIN_REQUESTS => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    org_id: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = parse_params(params)?;
                let requests = self
                    .auth
                    .list_join_requests(&p.org_id, p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "requests": requests }))
            }
            methods::RESOLVE_JOIN_REQUEST => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    org_id: String,
                    request_id: String,
                    approve: bool,
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = parse_params(params)?;
                let result = self
                    .auth
                    .resolve_join_request(
                        &p.org_id,
                        &p.request_id,
                        p.approve,
                        p.edge_url.as_deref(),
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            methods::LIST_NATIVE_DEVICES => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize, Default)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = if params.is_null() {
                    P::default()
                } else {
                    parse_params(params)?
                };
                let devices = self
                    .auth
                    .list_native_devices(p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&devices)
            }
            methods::REVOKE_NATIVE_DEVICE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    device_id: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = parse_params(params)?;
                let status = self
                    .auth
                    .revoke_native_device(&p.device_id, p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({
                    "ok": true,
                    "status": status,
                    "deviceId": p.device_id,
                }))
            }
            methods::EXPORT_RECOVERY_KEY => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                let recovery_key = self
                    .auth
                    .export_recovery_key()
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "recoveryKey": recovery_key }))
            }
            methods::RESTORE_RECOVERY_KEY => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    recovery_key: String,
                }
                let p: P = parse_params(params)?;
                let snapshot = self
                    .auth
                    .restore_recovery_key(&p.recovery_key)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::START_DEVICE_PAIRING => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize, Default)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = if params.is_null() {
                    P::default()
                } else {
                    parse_params(params)?
                };
                let started = self
                    .auth
                    .start_device_pairing(p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&started)
            }
            methods::POLL_DEVICE_PAIRING => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    session_id: String,
                }
                let p: P = parse_params(params)?;
                let status = self
                    .auth
                    .poll_device_pairing(&p.session_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&status)
            }
            methods::APPROVE_DEVICE_PAIRING => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    session_id: String,
                    #[serde(default)]
                    grant_full_tier: bool,
                }
                let p: P = parse_params(params)?;
                self.auth
                    .approve_device_pairing(&p.session_id, p.grant_full_tier)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::DENY_DEVICE_PAIRING => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    session_id: String,
                }
                let p: P = parse_params(params)?;
                self.auth
                    .deny_device_pairing(&p.session_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::REQUEST_DEVICE_PAIRING => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    input: String,
                    #[serde(default)]
                    edge_url: Option<String>,
                    #[serde(default)]
                    device_name: Option<String>,
                }
                let p: P = parse_params(params)?;
                let pending = self
                    .auth
                    .request_device_pairing(
                        &p.input,
                        p.edge_url.as_deref(),
                        p.device_name.as_deref(),
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&pending)
            }
            methods::COMPLETE_DEVICE_PAIRING => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    session_id: String,
                }
                let p: P = parse_params(params)?;
                let result = self
                    .auth
                    .complete_device_pairing(&p.session_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            methods::SYNC_TEAM_BOOKMARKS => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize, Default)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    #[serde(default)]
                    edge_url: Option<String>,
                }
                let p: P = if params.is_null() {
                    P::default()
                } else {
                    parse_params(params)?
                };
                let result = self
                    .auth
                    .sync_team_bookmarks(p.edge_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            _ => Err(RpcError::UnknownMethod(method.to_string())),
        }
    }
}

#[async_trait]
impl crate::remote_terminals::Relay for EngineRpc {
    async fn call(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        match self.forward(target, method, params).await? {
            RpcReply::Value(value) => Ok(value),
            RpcReply::Stream(_) => Err(RpcError::Failed(format!("{method} replied with a stream"))),
        }
    }
    async fn subscribe(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
        match self.forward(target, method, params).await? {
            RpcReply::Stream(stream) => Ok(stream),
            RpcReply::Value(_) => Err(RpcError::Failed(format!("{method} replied with a value"))),
        }
    }
}

impl EngineRpc {
    fn delegation(
        &self,
        method: &str,
        params: serde_json::Value,
        agent_origin: Option<crate::doc_host::DelegatedOrigin>,
    ) -> Result<RpcReply, RpcError> {
        match method {
            methods::REGISTER_DELEGATED_TASK => {
                let p: RegisterDelegatedParams = parse_params(params)?;
                let child = self
                    .workspace
                    .chat(&p.child_chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .filter(|child| child.parent_chat_id.as_deref() == Some(p.chat_id.as_str()))
                    .ok_or_else(|| RpcError::Failed("That chat isn't a child of this one".into()))?;
                let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
                let title: String = [p.title.as_deref(), child.title.as_deref()]
                    .into_iter()
                    .flatten()
                    .map(cielon_proto::view::single_line)
                    .find(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| "Subagent".into());
                let parent_chat_id = p.chat_id;
                let message_id = p.message_id;
                let mode = p.mode.unwrap_or_default();
                let completion_wake = p.completion_wake.unwrap_or_default();
                let (reg_outcome, task) = self.register_delegated_with_navigator_guardrails(
                    &parent_chat_id,
                    &child.id,
                    p.steer,
                    |awaiting_slot| {
                        self.sessions
                            .delegations()
                            .register_with_slot(
                                crate::delegation::NewTask {
                                    parent_turn_id: crate::delegation::current_turn(
                                        &self.doc_host,
                                        &parent_chat_id,
                                    ),
                                    parent_chat_id: parent_chat_id.clone(),
                                    target_device_id: child.device_id.clone(),
                                    message_id,
                                    harness: child.config.as_ref().map_or_else(
                                        || self.doc_host.harness_for(&child.id),
                                        |c| c.harness,
                                    ),
                                    model: child.config.as_ref().and_then(|c| c.model.clone()),
                                    title: title.chars().take(120).collect(),
                                    mode,
                                    completion_wake,
                                    baseline: crate::delegation::baseline_of(&sessions, &child),
                                    child_chat_id: child.id.clone(),
                                },
                                awaiting_slot,
                            )
                            .map_err(RpcError::Failed)
                    },
                )?;
                self.clear_pending_auto_writer(&child.id);
                self.org_sync
                    .register_share_child(&child.id, &task.parent_chat_id, None);
                let mut reply =
                    serde_json::to_value(&task).map_err(|e| RpcError::Failed(e.to_string()))?;
                if let Some(obj) = reply.as_object_mut() {
                    obj.insert(
                        "steeredActiveTurn".to_string(),
                        serde_json::Value::Bool(reg_outcome.steered_active_turn),
                    );
                    obj.insert(
                        "queuedForSlot".to_string(),
                        serde_json::Value::Bool(reg_outcome.queued_for_slot),
                    );
                }
                RpcReply::value(&reply)
            }
            methods::UPDATE_DELEGATED_TASK => {
                let p: UpdateDelegatedParams = parse_params(params)?;
                let tasks = self.sessions.delegations();
                let ok = match p.action.as_str() {
                    "cancel" => match tasks.cancel(&p.chat_id, &p.task_id) {
                        Some(task) => {
                            self.navigator_store()
                                .release_pending_retry_by_delegation(&p.task_id);
                            if task.is_open() && !task.awaiting_slot {
                                crate::delegation::interrupt(&self.doc_host, &task.child_chat_id);
                            }
                            true
                        }
                        None => false,
                    },
                    "acknowledge" => tasks.acknowledge(&p.chat_id, &p.task_id, p.status),
                    "async" => tasks.make_async(&p.chat_id, &p.task_id),
                    "discard" => {
                        let discarded = tasks.discard(&p.chat_id, &p.task_id);
                        if discarded {
                            self.navigator_store()
                                .release_pending_retry_by_delegation(&p.task_id);
                        }
                        discarded
                    }
                    "enqueueSlot" => {
                        let command = p.command.ok_or_else(|| {
                            RpcError::BadParams("enqueueSlot requires command".into())
                        })?;
                        let Some(task) = tasks
                            .of_parent(&p.chat_id)
                            .into_iter()
                            .find(|t| t.task_id == p.task_id)
                        else {
                            return RpcReply::value(&serde_json::json!({ "ok": false }));
                        };
                        let chats = self
                            .workspace
                            .read_chats()
                            .map_err(|e| RpcError::Failed(e.to_string()))?;
                        let mission_owner_id =
                            crate::navigator::root_navigator_chat(&chats, &p.chat_id).map(|root| {
                                if p.chat_id != root.id
                                    && self
                                        .doc_host
                                        .mission_board(&p.chat_id)
                                        .ok()
                                        .flatten()
                                        .is_some()
                                {
                                    p.chat_id.clone()
                                } else {
                                    root.id.clone()
                                }
                            });
                        let (mission_task_id, is_reviewer) = if let Some(tid) = p.mission_task_id {
                            (Some(tid), p.is_reviewer.unwrap_or(false))
                        } else if let Some(ref owner_id) = mission_owner_id
                            && let Ok(Some(board)) = self.doc_host.mission_board(owner_id)
                        {
                            board
                                .tasks
                                .iter()
                                .find_map(|mt| {
                                    if mt.reviewer_chat_id.as_deref()
                                        == Some(task.child_chat_id.as_str())
                                    {
                                        Some((Some(mt.id.clone()), true))
                                    } else if mt.worker_chat_id.as_deref()
                                        == Some(task.child_chat_id.as_str())
                                    {
                                        Some((Some(mt.id.clone()), false))
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or((None, false))
                        } else {
                            (None, false)
                        };
                        let origin =
                            if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Agent { .. }) {
                                agent_origin
                            } else {
                                self.doc_host
                                    .shared_agent_origin(&p.chat_id)
                                    .map_err(|reason| RpcError::PermissionDenied(reason.into()))?
                                    .map(|(_, origin)| origin)
                            };
                        let cmd = crate::delegation::QueuedSlotCommand {
                            child_chat_id: task.child_chat_id,
                            payload: command,
                            mission_owner_id,
                            mission_task_id,
                            is_reviewer,
                            origin_user_id: origin.as_ref().map(|o| o.user_id.clone()),
                            origin_share_chat_id: origin.map(|o| o.share_chat_id),
                        };
                        tasks
                            .attach_slot_command(&p.chat_id, &p.task_id, cmd)
                            .map_err(RpcError::Failed)?
                    }
                    other => return Err(RpcError::BadParams(format!("unknown action {other:?}"))),
                };
                RpcReply::value(&serde_json::json!({ "ok": ok }))
            }
            methods::NOTE_HANDED => {
                let p: NoteHandedParams = parse_params(params)?;
                let ok = self.sessions.note_handed(
                    &p.chat_id,
                    cielon_proto::AgentEvent::Handed {
                        index: p.index,
                        chat_id: p.handed_chat_id,
                        title: p.title,
                        message: p.message,
                    },
                );
                RpcReply::value(&serde_json::json!({ "ok": ok }))
            }
            methods::LIST_DELEGATED_TASKS => {
                let p: StopWaitingParams = parse_params(params)?;
                let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
                RpcReply::value(&self.sessions.delegations().views(&p.chat_id, &sessions))
            }
            methods::GET_ASYNC_DELEGATION => RpcReply::value(&serde_json::json!({
                "enabled": true,
                "chosen": true,
            })),
            methods::SET_ASYNC_DELEGATION => {
                let p: AsyncDelegationParams = parse_params(params)?;
                if p.enabled {
                    RpcReply::value(&serde_json::json!({
                        "enabled": true,
                        "chosen": true,
                    }))
                } else {
                    Err(RpcError::BadParams(
                        "Background delegation is always enabled and can no longer be disabled."
                            .into(),
                    ))
                }
            }
            _ => Err(RpcError::UnknownMethod(method.to_owned())),
        }
    }
}

#[async_trait]
impl RpcService for EngineRpc {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<RpcReply, RpcError> {
        // Capture attribution before the first await. A later owner turn must
        // never upgrade the permissions of work that a Driver already submitted.
        let agent_origin = match cielon_rpc::caller() {
            cielon_rpc::Caller::Agent { chat: None }
                if matches!(method, methods::WATCH_SHARED_CHATS | methods::GET_CHAT_SHARE) =>
            {
                return Err(RpcError::PermissionDenied(
                    "Cannot verify the originating chat".into(),
                ));
            }
            cielon_rpc::Caller::Agent { chat: Some(chat) }
                if matches!(
                    method,
                    methods::QUEUE_COMMAND
                        | methods::QUEUE_MESSAGE
                        | methods::WATCH_SHARED_CHATS
                        | methods::GET_CHAT_SHARE
                ) || (method == methods::UPDATE_DELEGATED_TASK
                    && params["action"] == "enqueueSlot") =>
            {
                self.doc_host
                    .shared_agent_origin(&chat)
                    .map_err(|reason| RpcError::PermissionDenied(reason.into()))?
                    .map(|(_, origin)| origin)
            }
            _ => None,
        };
        let mut params = self.agent_gate(method, params).await?;
        if let Some(grant) = cielon_rpc::caller().peer_grant().cloned() {
            params = self.shared_peer_gate(method, params, &grant).await?;
        }
        if method == methods::ADD_AGENT_API_KEY {
            match params.get("targetDeviceId") {
                None | Some(serde_json::Value::Null) => {}
                Some(serde_json::Value::String(target)) if target.is_empty() => {
                    params.as_object_mut().map(|p| p.remove("targetDeviceId"));
                }
                Some(serde_json::Value::String(_)) => {}
                Some(_) => return Err(RpcError::BadParams("targetDeviceId must be a device id".into())),
            }
        }
        if method == methods::DEVICE_STATS {
            return self.device_stats(params).await;
        }
        if is_chat_write_method(method)
            && let Some(chat_id) = params.get("chatId").and_then(|v| v.as_str())
        {
            self.doc_host
                .ensure_writable(chat_id)
                .map_err(engine_rpc_error)?;
        }
        if forwardable(method)
            && let Some(target) = params.get("targetDeviceId").and_then(|v| v.as_str())
            && target != self.doc_host.device_id()
        {
            if agent_origin.is_some() {
                return Err(RpcError::PermissionDenied(
                    "Cannot forward a shared turn without its verified author".into(),
                ));
            }
            let target = target.to_string();
            if method == methods::INSTALL_PLUGIN && params.get("path").is_some_and(|p| !p.is_null()) {
                return Err(RpcError::BadParams(
                    "Another device installs a plugin from a link (url), not a file on this one".into(),
                ));
            }
            if cielon_rpc::peer_refused(method, &params) {
                return Err(RpcError::Failed(format!(
                    "{method}: only that device's own window can do that. It's waiting for you there."
                )));
            }
            if cielon_rpc::app_forward_only(method, &params) {
                if !cielon_rpc::caller().is_local() {
                    return Err(crate::plugins::reviews::needed("Allowing a plugin on another device"));
                }
                let reply = self.forward(&target, method, params).await;
                return reply.map_err(|error| remote_plugins::older_engine(&target, method, error));
            }
            if method == methods::ADD_AGENT_API_KEY {
                return self.forward_api_key(&target, params).await;
            }
            if crate::cloud_accounts::handles(method)
                && (crate::cloud_accounts::is_cloud_accounts_target(&target)
                    || target == "org-cloud"
                    || (cielon_proto::is_cloud_device(&target, "")
                        && !crate::runner::is_cloud_platform()))
            {
                let scope = target_cloud_scope(&target, &params)?;
                reject_peer_for_org(scope)?;
                return Box::pin(crate::cloud_accounts::dispatch(
                    self.cloud_for(scope),
                    self.agent_accounts.clone(),
                    method,
                    params,
                ))
                .await;
            }
            if cielon_proto::is_cloud_device(&target, "")
                || crate::cloud_accounts::is_cloud_accounts_target(&target)
                || target == "org-cloud"
            {
                let scope = target_cloud_scope(&target, &params)?;
                reject_peer_for_org(scope)?;
                if let Some(reply) = self.answer_for_cloud(&target, method, &params, scope).await {
                    return reply;
                }
            }
            if matches!(
                method,
                methods::START_AGENT_LOGIN
                    | methods::POLL_AGENT_LOGIN
                    | methods::COMPLETE_AGENT_LOGIN
                    | methods::CANCEL_AGENT_LOGIN
            ) {
                return self.forward_agent_login(&target, method, params).await;
            }
            if method == methods::OPEN_TERMINAL
                && let Some(previews) = &self.previews
            {
                previews.warm_peer(&target);
            }
            if matches!(
                method,
                methods::SUBSCRIBE_TERMINAL
                    | methods::WRITE_TERMINAL
                    | methods::RESIZE_TERMINAL
                    | methods::CLOSE_TERMINAL
            ) {
                return self.remote_terminal(&target, method, params).await;
            }
            if method == methods::UPDATE_STATUS {
                return self.follow_update_status(target, params).await;
            }
            if method == methods::APPLY_UPDATE {
                return self.forward_apply_update(&target, params).await;
            }
            if method == methods::RUN_COMMAND && params["background"] == true {
                let started = self.forward(&target, method, params).await?;
                if let RpcReply::Value(started) = &started {
                    self.show_command(Some(&target), started);
                }
                return Ok(started);
            }
            return self.forward(&target, method, params).await;
        }
        if matches!(
            method,
            methods::SIGN_OUT
                | methods::SELECT_ORG
                | methods::COMPLETE_AGENT_LOGIN
                | methods::ACTIVATE_AGENT_ACCOUNT
                | methods::FORGET_AGENT_ACCOUNT
        ) {
            self.voice.retire();
        }
        if voice_remote::handles(method) {
            return self.voice_remote(method, params).await;
        }
        if method == methods::SIGN_OUT
            && self.auth().is_ok_and(|auth| !auth.is_runner())
            && let Some(plugins) = self.plugins.clone()
        {
            Box::pin(plugins.retire_signing_key()).await;
        }
        if AuthRpc::handles(method) {
            return AuthRpc::new(self.auth()?.clone())
                .handle(method, params)
                .await;
        }
        if crate::plugins::handles(method) {
            let Some(plugins) = self.plugins.clone() else {
                return Err(RpcError::Failed("Plugins aren't available here".into()));
            };
            return Box::pin(async move { plugins.dispatch(method, params).await }).await;
        }
        if crate::mcp_servers::handles(method) {
            let Some(mcp_servers) = self.mcp_servers.clone() else {
                return Err(RpcError::Failed("MCP servers aren't available here".into()));
            };
            return Box::pin(async move { mcp_servers.handle_rpc(method, params).await }).await;
        }
        if crate::acp_registry::handles(method) {
            return Box::pin(crate::acp_registry::dispatch(
                &self.registry,
                self.harness_updates.as_ref(),
                method,
                params,
            ))
            .await;
        }
        if method == methods::ORG_VAULT_ENROLL_DEVICE {
            if params.get("scope").is_some_and(|v| !v.is_null())
                && parse_cloud_scope(&params)? != cielon_proto::CloudScope::Org
            {
                return Err(RpcError::BadParams(
                    "OrgVaultEnrollDevice requires scope \"org\"".into(),
                ));
            }
            reject_peer_for_org(cielon_proto::CloudScope::Org)?;
            let device_id = self.doc_host.device_id();
            if crate::runner::is_cloud_platform() || cielon_proto::is_cloud_device(device_id, "") {
                return Err(RpcError::Failed(
                    "Only local devices can enroll with Org Vault.".into(),
                ));
            }
            let cloud = self.cloud_for(cielon_proto::CloudScope::Org);
            if !cloud.is_available() {
                return Err(RpcError::Failed(crate::cloud_client::UNAVAILABLE.into()));
            }
            let key = crate::mcp_servers::vault_client::LaptopDeviceKey::new(
                self.repos.data_dir(),
                device_id,
            );
            let public_key = key
                .public_key_b64url()
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            let status = cloud
                .enroll_local_device(device_id, &public_key)
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            return RpcReply::value(&status);
        }
        if crate::org_catalog::handles(method) {
            reject_peer_for_org(cielon_proto::CloudScope::Org)?;
            return crate::org_catalog::dispatch(
                &self.org_sync,
                self.plugins.as_ref(),
                self.mcp_servers.as_deref(),
                self.repos.data_dir(),
                method,
                params,
            )
            .await;
        }
        if crate::cloud_client::handles(method) {
            let scope = if matches!(
                method,
                methods::ORG_CLOUD_MEMBER_USAGE | methods::ORG_CLOUD_SET_MEMBER_CAP
            ) {
                if params.get("scope").is_some_and(|v| !v.is_null())
                    && parse_cloud_scope(&params)? != cielon_proto::CloudScope::Org
                {
                    return Err(RpcError::BadParams(
                        "Org Cloud RPCs require scope \"org\"".into(),
                    ));
                }
                cielon_proto::CloudScope::Org
            } else if matches!(
                method,
                methods::CLOUD_SESSION_WAKE
                    | methods::CLOUD_SESSION_SLEEP
                    | methods::CLOUD_SESSION_RETRY
                    | methods::CLOUD_SESSION_DELETE
                    | methods::CLOUD_SESSION_SET_REACH
            ) {
                self.session_cloud_scope(&params)?
            } else {
                parse_cloud_scope(&params)?
            };
            reject_peer_for_org(scope)?;
            if matches!(
                method,
                methods::CLOUD_SESSION_WAKE | methods::CLOUD_SESSION_RETRY
            ) && let Ok(p) = serde_json::from_value::<ChatParams>(params.clone())
                && let Err(err) = self.doc_host.restart_waiting_clocks(&p.chat_id)
            {
                tracing::warn!(chat = %p.chat_id, %err, "waiting messages not restarted for a wake");
            }
            return Box::pin(crate::cloud_client::dispatch(
                self.cloud_for(scope),
                &self.agent_accounts,
                method,
                params,
            ))
            .await;
        }
        if crate::cloud_accounts::handles(method)
            && parse_cloud_scope(&params)? == cielon_proto::CloudScope::Org
            && !crate::runner::is_cloud_platform()
        {
            reject_peer_for_org(cielon_proto::CloudScope::Org)?;
            return Box::pin(crate::cloud_accounts::dispatch(
                self.cloud_for(cielon_proto::CloudScope::Org),
                self.agent_accounts.clone(),
                method,
                params,
            ))
            .await;
        }
        match method {
            methods::ENGINE_INFO => RpcReply::value(&self.engine_info),
            methods::LIST_CLOUD_BRANCHES => Box::pin(self.cloud_branches(params)).await,
            methods::ENGINE_READY => RpcReply::value(&serde_json::json!({ "ready": true })),
            methods::LIST_HARNESSES => {
                let include = include_registry(&params);
                if refresh_harnesses(&params) {
                    cielon_harness::shell_env::allow_explicit_retry();
                }
                let registry = self.registry.clone();
                let descriptors =
                    tokio::task::spawn_blocking(move || registry.descriptors_for(include))
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&descriptors)
            }
            methods::INSTALL_HARNESS => {
                let p: ListModelsParams = parse_params(params)?;
                let installing = self.registry.installs.begin(p.harness)?;
                let descriptors = install_harness_with(&self.registry, p.harness, || {
                    run_requested_install(p.harness, installing.cancel.clone())
                })
                .await?;
                RpcReply::value(&descriptors)
            }
            methods::CANCEL_INSTALL => {
                let p: ListModelsParams = parse_params(params)?;
                self.registry.installs.cancel(p.harness);
                RpcReply::value(&serde_json::json!({}))
            }
            methods::GET_TITLE_SETTINGS => RpcReply::value(&self.registry.title_settings()),
            // Older clients still ask for this setting. Cielon never injects a Git hook.
            methods::GET_COMMIT_CREDIT => {
                RpcReply::value(&serde_json::json!({ "enabled": false, "cloud": false }))
            }
            methods::SET_COMMIT_CREDIT => Err(RpcError::Failed(
                "Automatic commit attribution is unavailable in Cielon.".into(),
            )),
            methods::SET_TITLE_SETTINGS => {
                let p: crate::registry::TitleSettings = parse_params(params)?;
                self.registry
                    .set_title_settings(p)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.title_settings())
            }
            methods::GET_NATIVE_SUBAGENTS => {
                RpcReply::value(&self.registry.native_subagent_settings())
            }
            methods::SET_NATIVE_SUBAGENTS => {
                let p: SetHarnessEnabledParams = parse_params(params)?;
                self.registry
                    .set_native_subagents(p.harness, p.enabled)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.native_subagent_settings())
            }
            methods::GET_CODE_MODE => RpcReply::value(&self.registry.code_mode_settings()),
            methods::GET_ZERON_MCP_ONLY => RpcReply::value(&self.registry.zeron_mcp_only_settings()),
            methods::SET_ZERON_MCP_ONLY => {
                let p: SetHarnessEnabledParams = parse_params(params)?;
                self.registry
                    .set_zeron_mcp_only(p.harness, p.enabled)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.zeron_mcp_only_settings())
            }
            methods::SET_CODE_MODE => {
                let p: SetHarnessEnabledParams = parse_params(params)?;
                self.registry
                    .set_code_mode(p.harness, p.enabled)
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&self.registry.code_mode_settings())
            }
            methods::SET_HARNESS_ENABLED => {
                let include = include_registry(&params);
                let p: SetHarnessEnabledParams = parse_params(params)?;
                if p.enabled {
                    cielon_harness::shell_env::allow_explicit_retry();
                }
                update_harness_enabled(&self.registry, p.harness, p.enabled).await?;
                if let Some(coordinator) = &self.harness_updates {
                    coordinator.refresh_enabled();
                }
                let registry = self.registry.clone();
                let descriptors =
                    tokio::task::spawn_blocking(move || registry.descriptors_for(include))
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&descriptors)
            }
            methods::BLIND_COMPARISON => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::Failed("Local comparisons only".into()));
                }
                let p: crate::blind_comparison::Params = parse_params(params)?;
                let space = self.local_project_action_space(&p.space)?;
                let owner = match self.engine_info.workspace_scope {
                    WorkspaceScope::Local => "local".to_owned(),
                    _ => self.org_sync.current_user_id()
                        .ok_or_else(|| RpcError::Failed("Sign in to compare".into()))?,
                };
                let result = crate::blind_comparison::handle(
                    self.repos.data_dir().join("comparisons"), self.registry.clone(),
                    owner, space.path.into(), p,
                ).await.map_err(|_| RpcError::Failed("Comparison unavailable".into()))?;
                RpcReply::value(&result)
            }
            methods::LIST_MODELS => {
                let p: ListModelsParams = parse_params(params)?;
                if p.force {
                    cielon_harness::shell_env::allow_explicit_retry();
                }
                let lease = std::sync::Arc::new(self.registry.execution_lease(p.harness).await);
                let harness = self
                    .registry
                    .resolve(p.harness)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let models = list_models_retrying_context_change(
                    self.repos.data_dir(),
                    harness,
                    p.force,
                    Some(lease),
                )
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?;
                if let Some(plugins) = &self.plugins {
                    plugins.agents().observe_models(p.harness, &models);
                }
                RpcReply::value(&models)
            }
            methods::LIST_SKILLS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    harness: HarnessId,
                    #[serde(default)]
                    chat_id: Option<String>,
                    #[serde(default)]
                    space_id: Option<String>,
                    #[serde(default)]
                    path: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let root = self
                    .catalog_root(&FileSearchParams {
                        query: String::new(),
                        chat_id: p.chat_id,
                        space_id: p.space_id,
                        path: p.path,
                    })
                    .await?;
                let skills = self
                    .registry
                    .discover_skills(p.harness, &root)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&skills)
            }
            methods::LIST_COMMANDS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    harness: HarnessId,
                    #[serde(default)]
                    chat_id: Option<String>,
                    #[serde(default)]
                    space_id: Option<String>,
                    #[serde(default)]
                    path: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let root = self
                    .catalog_root(&FileSearchParams {
                        query: String::new(),
                        chat_id: p.chat_id,
                        space_id: p.space_id,
                        path: p.path,
                    })
                    .await?;
                let commands = self
                    .registry
                    .discover_commands(p.harness, &root)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&commands)
            }
            methods::QUEUE_COMMAND => {
                let p: QueueCommandParams = parse_params(params)?;
                let origin = agent_origin;
                let command_id = self
                    .doc_host
                    .queue_command_with_transfers_and_origin(
                        &p.chat_id,
                        p.command,
                        p.transfers,
                        origin,
                    )
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "commandId": command_id }))
            }
            methods::WARM_START => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct WarmStartParams {
                    chat_id: String,
                    request: cielon_proto::RunRequest,
                    #[serde(default)]
                    typed: bool,
                }
                let p: WarmStartParams = parse_params(params.clone())?;
                let Some(harness) = p.request.harness else {
                    return Err(RpcError::BadParams("a warm start names its harness".into()));
                };
                if warm_signed_out(
                    self.agent_accounts.watch_snapshots().borrow().as_ref(),
                    harness,
                    |name| std::env::var_os(name).is_some_and(|v| !v.is_empty()),
                ) {
                    self.sessions.warm_stop(&p.chat_id).await;
                    return RpcReply::value(
                        &serde_json::json!({ "outcome": crate::sessions::WarmOutcome::Unsupported }),
                    );
                }
                if params
                    .get("targetDeviceId")
                    .and_then(|v| v.as_str())
                    .is_some_and(|target| target != self.doc_host.device_id())
                {
                    return RpcReply::value(&serde_json::json!({ "outcome": crate::sessions::WarmOutcome::Unsupported }));
                }
                let outcome = self
                    .sessions
                    .warm_start(&p.chat_id, harness, p.request, p.typed)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "outcome": outcome }))
            }
            methods::WARM_STOP => {
                let p: ChatParams = parse_params(params)?;
                self.sessions.warm_stop(&p.chat_id).await;
                RpcReply::value(&serde_json::json!({}))
            }
            methods::TAKE_PROJECT_ACTION_SETUP => {
                let p: TakeProjectActionSetupParams = parse_params(params)?;
                let outcome = self
                    .project_actions
                    .take_setup_handoff(&p.command_id, &p.chat_id);
                match outcome {
                    Some(outcome) => RpcReply::value(&serde_json::json!({
                        "ready": true,
                        "setupAction": outcome.setup_action,
                        "setupError": outcome.setup_error,
                    })),
                    None => RpcReply::value(&serde_json::json!({ "ready": false })),
                }
            }
            methods::RETRY_DELIVERY => {
                let p: ChatParams = parse_params(params)?;
                self.doc_host
                    .retry_delivery(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({}))
            }
            methods::RELAY_COMMAND => {
                let p: RelayCommandParams = parse_params(params)?;
                let outcome = self
                    .doc_host
                    .ingest_relayed_command(&p.chat_id, p.entry)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "outcome": outcome }))
            }
            methods::FORK_SIDE_CHAT => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct ForkParams {
                    chat_id: String,
                    source_chat_id: String,
                    #[serde(default)]
                    parent_chat_id: Option<String>,
                }
                let p: ForkParams = parse_params(params)?;
                let parent_chat_id = p
                    .parent_chat_id
                    .clone()
                    .filter(|id| !id.trim().is_empty())
                    .unwrap_or_else(|| p.source_chat_id.clone());
                let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
                let source = self
                    .workspace
                    .chat(&p.source_chat_id)
                    .map_err(failed)?
                    .ok_or_else(|| RpcError::Failed("Source chat no longer exists".into()))?;
                if source.device_id != self.doc_host.device_id() {
                    return Err(RpcError::Failed(
                        "Fork must be created on the source device".into(),
                    ));
                }
                if let Some(existing) = self
                    .workspace
                    .chat(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                {
                    if existing.parent_chat_id.as_deref() == Some(parent_chat_id.as_str()) {
                        return RpcReply::value(&existing);
                    }
                    return Err(RpcError::Failed("Chat id already exists".into()));
                }
                let source_doc = self.doc_host.open_async(&p.source_chat_id).await.map_err(failed)?;
                let entries = source_doc
                    .doc()
                    .read_entries()
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let boundary = entries
                    .iter()
                    .rposition(|entry| {
                        entry.role == cielon_doc::MessageRole::Assistant
                            && entry.status == Some(cielon_doc::MessageStatus::Complete)
                    })
                    .ok_or_else(|| {
                        RpcError::Failed(
                            "Wait for a completed response before starting a side chat".into(),
                        )
                    })?;
                let mut chat = source.clone();
                chat.id = p.chat_id;
                chat.parent_chat_id = Some(parent_chat_id);
                chat.title = None;
                chat.archived = false;
                chat.created_at = chrono::Utc::now();
                chat.last_message_at = None;
                chat.last_message_preview = None;
                chat.last_seen_at = None;
                chat.harness_session_id = None;
                chat.harness_session_cwd = None;
                chat.room_gen = Some(2);
                let target = self.doc_host.open_async(&chat.id).await.map_err(failed)?;
                let existing = target
                    .doc()
                    .read_entries()
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                for entry in entries[..=boundary]
                    .iter()
                    .filter(|entry| !existing.iter().any(|e| e.id == entry.id))
                {
                    let mut entry = entry.clone();
                    for part in &mut entry.parts {
                        match part {
                            cielon_doc::MessagePart::Input {
                                resolved, answers, ..
                            } => {
                                if !*resolved {
                                    *answers = Some(Vec::new());
                                }
                                *resolved = true;
                            }
                            cielon_doc::MessagePart::Tool {
                                subagent_status, ..
                            } if *subagent_status == Some(cielon_doc::SubagentStatus::Running) => {
                                *subagent_status = Some(cielon_doc::SubagentStatus::Failed);
                            }
                            _ => {}
                        }
                    }
                    target
                        .doc()
                        .push_message(&entry)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                }
                let marker_id = format!("fork:{}", chat.id);
                if !existing.iter().any(|e| e.id == marker_id) {
                    let source_title = source
                        .title
                        .clone()
                        .or_else(|| source.last_message_preview.clone())
                        .unwrap_or_else(|| "New session".into());
                    target
                        .doc()
                        .push_message(&cielon_doc::SessionMessageEntry {
                            duration_ms: None,
                            id: marker_id.clone(),
                            role: cielon_doc::MessageRole::System,
                            parts: vec![cielon_doc::MessagePart::Fork {
                                id: marker_id,
                                source_chat_id: source.id.clone(),
                                source_title,
                            }],
                            created_at: chrono::Utc::now().timestamp_millis(),
                            device_id: self.doc_host.device_id().to_owned(),
                            status: Some(cielon_doc::MessageStatus::Complete),
                            continuation_of: None,
                            author_user_id: None,
                            author_name: None,
                            human_only: false,
                        })
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                }
                self.doc_host.persist_fork(&target).map_err(failed)?;
                self.workspace.import_chat_row(&chat).map_err(failed)?;
                if let Some(parent) = chat.parent_chat_id.as_deref() {
                    self.org_sync.register_share_child(&chat.id, parent, None);
                }
                RpcReply::value(&chat)
            }
            methods::POST_NOTIFICATION => {
                #[derive(serde::Deserialize)]
                struct Params {
                    source: String,
                    title: String,
                    #[serde(default)]
                    body: String,
                    #[serde(default)]
                    session: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let title: String = p.title.lines().next().unwrap_or_default().trim().chars().take(120).collect();
                if title.is_empty() || p.source.is_empty() {
                    return Err(RpcError::BadParams("A notification needs a title and who asked".into()));
                }
                let outcome = crate::desktop_notify::post_for(
                    self.repos.data_dir(),
                    &self.viewport_focus,
                    &p.source,
                    &title,
                    &p.body,
                    p.session.as_deref(),
                );
                RpcReply::value(&serde_json::json!({ "outcome": outcome }))
            }
            methods::SET_VIEWPORT_FOCUS => {
                #[derive(serde::Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    viewport_id: String,
                    focused: bool,
                }
                let p: Params = parse_params(params)?;
                self.viewport_focus.set(&p.viewport_id, p.focused);
                RpcReply::value(&serde_json::json!({}))
            }
            methods::FOCUS_CHAT => {
                let p: ChatParams = parse_params(params)?;
                self.doc_host
                    .focus_chat_async(&p.chat_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({}))
            }
            methods::WATCH_DOC_MESSAGES => {
                let opening_tail = params
                    .get("openingTail")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let options = cielon_doc::DiffOptions {
                    part_patches: params
                        .get("partPatches")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                };
                let window = params
                    .get("window")
                    .filter(|v| !v.is_null())
                    .map(|v| serde_json::from_value::<cielon_doc::TranscriptWindow>(v.clone()))
                    .transpose()
                    .map_err(|e| RpcError::BadParams(e.to_string()))?;
                let known = params
                    .get("known")
                    .filter(|v| !v.is_null())
                    .map(|v| serde_json::from_value::<Vec<(String, u64)>>(v.clone()))
                    .transpose()
                    .map_err(|e| RpcError::BadParams(e.to_string()))?;
                let p: ChatParams = parse_params(params)?;
                let viewer = (!matches!(cielon_rpc::caller(), cielon_rpc::Caller::Agent { .. }))
                    .then(|| self.sessions.retain_viewer(&p.chat_id));
                if let Some(window) = window {
                    return windowed_doc_messages_stream(self.doc_host.clone(), p.chat_id, window)
                        .await
                        .map(|stream| {
                            RpcReply::Stream(
                                stream
                                    .map(move |frame| {
                                        let _held = &viewer;
                                        frame
                                    })
                                    .boxed(),
                            )
                        });
                }
                let interest = self.diff_sync.retain_chat(&p.chat_id);
                let stream = if let Some(known) = known {
                    since_doc_messages_stream(self.doc_host.clone(), p.chat_id, options, known).await?
                } else if opening_tail {
                    opening_doc_messages_stream(self.doc_host.clone(), p.chat_id, options).await?
                } else {
                    let handle = self
                        .doc_host
                        .open_async(&p.chat_id)
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    doc_messages_stream(handle.watch_messages(), handle.doc_arc(), options)
                };
                Ok(RpcReply::Stream(
                    stream
                        .map(move |frame| {
                            let _held = (&interest, &viewer);
                            frame
                        })
                        .boxed(),
                ))
            }
            methods::FORK_CHAT => {
                let p: cielon_proto::ForkChatParams = parse_params(params)?;
                self.fork_chat(p).await
            }
            methods::WATCH_QUEUE => {
                let p: ChatParams = parse_params(params)?;
                let handle = self
                    .doc_host
                    .open_async(&p.chat_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let rx = handle.watch_queue();
                Ok(RpcReply::Stream(
                    futures::stream::unfold((rx, true), |(mut rx, first)| async move {
                        if !first {
                            rx.changed().await.ok()?;
                        }
                        let items = rx.borrow_and_update().clone();
                        let value = serde_json::json!({ "items": items });
                        Some((value, (rx, false)))
                    })
                    .boxed(),
                ))
            }
            methods::QUEUE_MESSAGE => {
                let p: QueueMessageParams = parse_params(params)?;
                self.doc_host
                    .ensure_writable(&p.chat_id)
                    .map_err(engine_rpc_error)?;
                if let Some(cfg) = &p.config {
                    let switching = self
                        .workspace
                        .chat(&p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?
                        .and_then(|chat| chat.config)
                        .is_some_and(|current| current.harness != cfg.harness);
                    if switching && !self.host_switches_providers(&p.chat_id) {
                        return Err(RpcError::Failed(
                            "This chat's computer needs a newer Cielon to switch provider".into(),
                        ));
                    }
                }
                let origin = agent_origin;
                let id = self
                    .doc_host
                    .queue_message_with_config_proposal_id_and_origin(
                        &p.chat_id,
                        &p.text,
                        p.attachments,
                        p.hold_for_turn_end,
                        p.transfers,
                        p.config,
                        p.proposal_apply,
                        p.message_id,
                        origin,
                    )
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "id": id }))
            }
            methods::UPDATE_QUEUED_MESSAGE => {
                let p: QueuedMessageParams = parse_params(params)?;
                let changed = self
                    .doc_host
                    .update_queued_message(&p.chat_id, &p.id, &p.text)
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "changed": changed }))
            }
            methods::BEGIN_QUEUED_MESSAGE_EDIT => {
                let p: BeginQueuedMessageEditParams = parse_params(params)?;
                let outcome = self
                    .doc_host
                    .begin_queued_message_edit(
                        &p.chat_id,
                        &p.id,
                        &p.editor_device_id,
                        &p.editor_instance_id,
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(
                    &serde_json::to_value(outcome).map_err(|e| RpcError::Failed(e.to_string()))?,
                )
            }
            methods::RENEW_QUEUED_MESSAGE_EDIT => {
                let p: RenewQueuedMessageEditParams = parse_params(params)?;
                let outcome = self
                    .doc_host
                    .renew_queued_message_edit(&p.chat_id, &p.id, &p.lease_id)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(
                    &serde_json::to_value(outcome).map_err(|e| RpcError::Failed(e.to_string()))?,
                )
            }
            methods::FINISH_QUEUED_MESSAGE_EDIT => {
                let p: FinishQueuedMessageEditParams = parse_params(params)?;
                let action = match p.action {
                    FinishQueuedMessageEditAction::Commit => {
                        crate::doc_host::FinishQueueEditAction::Commit
                    }
                    FinishQueuedMessageEditAction::Cancel => {
                        crate::doc_host::FinishQueueEditAction::Cancel
                    }
                    FinishQueuedMessageEditAction::Discard => {
                        crate::doc_host::FinishQueueEditAction::Discard
                    }
                    FinishQueuedMessageEditAction::ReleaseUnchanged => {
                        crate::doc_host::FinishQueueEditAction::ReleaseUnchanged
                    }
                };
                let outcome = self
                    .doc_host
                    .finish_queued_message_edit_with_attachments(
                        &p.chat_id,
                        &p.id,
                        &p.lease_id,
                        action,
                        p.text.as_deref(),
                        p.expected_text_hash.as_deref(),
                        p.attachments.as_deref(),
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(
                    &serde_json::to_value(outcome).map_err(|e| RpcError::Failed(e.to_string()))?,
                )
            }
            methods::MOVE_QUEUED_MESSAGE => {
                let p: QueuedMessageParams = parse_params(params)?;
                let changed = self
                    .doc_host
                    .move_queued_message(&p.chat_id, &p.id, p.to_index)
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "changed": changed }))
            }
            methods::REMOVE_QUEUED_MESSAGE => {
                let p: QueuedMessageParams = parse_params(params)?;
                let removed = self
                    .doc_host
                    .remove_queued_message(&p.chat_id, &p.id)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "removed": removed }))
            }
            methods::STOP_BACKGROUND_TASK => {
                let p: BackgroundTaskParams = parse_params(params)?;
                if let Some((id, device)) = crate::commands::CommandTask::parse(&p.task_id) {
                    match device.filter(|d| d != self.doc_host.device_id()) {
                        Some(device) => {
                            self.forward(
                                &device,
                                methods::STOP_COMMAND,
                                serde_json::json!({ "id": id }),
                            )
                            .await?;
                        }
                        None => {
                            self.commands.stop(&id).await.map_err(RpcError::Failed)?;
                        }
                    }
                    self.sessions.hide_command(&p.chat_id, &p.task_id);
                    return RpcReply::value(&serde_json::json!({ "stopping": true }));
                }
                let stopping = self.sessions.stop_background_task(&p.chat_id, &p.task_id);
                RpcReply::value(&serde_json::json!({ "stopping": stopping }))
            }
            methods::AWAIT_BACKGROUND => {
                let p: AwaitBackgroundParams = parse_params(params)?;
                if p.task_ids.is_empty() || p.task_ids.len() > 20 {
                    return Err(RpcError::BadParams("name 1 to 20 task ids".into()));
                }
                match self
                    .sessions
                    .await_background(&p.chat_id, &p.task_ids, p.waiting.unwrap_or(true))
                {
                    Ok(outcome) => RpcReply::value(&serde_json::json!({
                        "matched": outcome.matched,
                        "unmatched": outcome.unmatched,
                    })),
                    Err(crate::sessions::AwaitRefused::NoRun) => Err(RpcError::Failed(
                        "This chat has no running agent here".into(),
                    )),
                    Err(crate::sessions::AwaitRefused::NoWake) => Err(RpcError::Failed(
                        "This agent's runtime doesn't wake it when background work ends, so it \
                         can't wait on it after its turn. Wait for the work inside your turn \
                         (poll or read its output) before you finish."
                            .into(),
                    )),
                }
            }
            methods::REGISTER_DELEGATED_TASK
            | methods::UPDATE_DELEGATED_TASK
            | methods::NOTE_HANDED
            | methods::LIST_DELEGATED_TASKS
            | methods::GET_ASYNC_DELEGATION
            | methods::SET_ASYNC_DELEGATION => self.delegation(method, params, agent_origin),
            methods::GET_NAVIGATOR_SETTINGS
            | methods::SET_NAVIGATOR_SETTINGS
            | methods::LIST_CREW
            | methods::GET_MISSION_BOARD
            | methods::WATCH_MISSION_BOARD
            | methods::UPSERT_MISSION_BOARD
            | methods::LAND_MISSION_TASK
            | methods::DISCARD_MISSION_TASK
            | methods::CONTINUE_NAVIGATOR
            | methods::ROUTE_TO_NAVIGATOR
            | methods::DISPATCH_FLEET_ROLE
            | methods::RESTORE_MISSION_WORKTREE
            | methods::EXPORT_GIT_BUNDLE => self
                .handle_navigator(method, params)
                .await?
                .ok_or_else(|| RpcError::UnknownMethod(method.to_string())),
            methods::STOP_WAITING => {
                let p: StopWaitingParams = parse_params(params)?;
                let stopped = self.sessions.stop_waiting(&p.chat_id);
                RpcReply::value(&serde_json::json!({ "stopped": stopped }))
            }
            methods::READ_BACKGROUND_TASK_OUTPUT => {
                let p: BackgroundTaskParams = parse_params(params)?;
                if let Some((id, device)) = crate::commands::CommandTask::parse(&p.task_id) {
                    let output = match device.filter(|d| d != self.doc_host.device_id()) {
                        Some(device) => match self
                            .forward(
                                &device,
                                methods::READ_COMMAND_OUTPUT,
                                serde_json::json!({ "id": id, "tail": true }),
                            )
                            .await
                        {
                            Ok(RpcReply::Value(value)) => serde_json::from_value(value).ok(),
                            _ => None,
                        },
                        None => self.commands.tail(&id).ok(),
                    };
                    let output: Option<cielon_proto::BackgroundTaskOutput> = output;
                    return RpcReply::value(&output);
                }
                let output = self
                    .sessions
                    .background_task_output(&p.chat_id, &p.task_id)
                    .await;
                RpcReply::value(&output)
            }
            methods::SEND_QUEUED_MESSAGE_NOW => {
                let p: QueuedMessageParams = parse_params(params)?;
                let sent = self
                    .doc_host
                    .send_queued_now(&p.chat_id, &p.id)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "sent": sent }))
            }
            methods::STEER_QUEUED_MESSAGE_NOW => {
                let p: QueuedMessageParams = parse_params(params)?;
                let sent = self
                    .doc_host
                    .steer_queued_now(&p.chat_id, &p.id)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "sent": sent }))
            }
            methods::PROBE_SYNC => {
                if params.get("retry").and_then(serde_json::Value::as_bool) == Some(true)
                    && let Some(auth) = &self.auth
                {
                    auth.retry_refresh();
                }
                self.workspace.probe();
                self.doc_host.probe_open_chats();
                self.doc_host.probe_edge_reachability();
                RpcReply::value(&serde_json::json!({}))
            }
            methods::SYNC_STATUS => {
                fn room_json(s: &cielon_sync::RoomStatsSnapshot) -> serde_json::Value {
                    serde_json::json!({
                        "connected": s.connected,
                        "synced": s.synced,
                        "lastPushedMs": s.last_pushed_ms,
                        "lastAckMs": s.last_ack_ms,
                        "rejoins": s.rejoins,
                        "probes": s.probes,
                        "fullResyncs": s.full_resyncs,
                        "disconnects": s.disconnects,
                        "rejected": s.rejected,
                    })
                }
                fn chat2_json(s: &cielon_sync::ChatStatsSnapshot) -> serde_json::Value {
                    serde_json::json!({
                        "connected": s.connected,
                        "cursor": s.cursor,
                        "headSeq": s.head_seq,
                        "seqFloor": s.seq_floor,
                        "checkpointSeq": s.checkpoint_seq,
                        "checkpointSize": s.checkpoint_size,
                        "rowCount": s.row_count,
                        "rowBytes": s.row_bytes,
                        "pendingPushes": s.pending_pushes,
                        "rejoins": s.rejoins,
                        "disconnects": s.disconnects,
                        "rejected": s.rejected,
                        "serverResets": s.server_resets,
                    })
                }
                let workspace = self.workspace.sync_status();
                let chats: Vec<serde_json::Value> = self
                    .doc_host
                    .sync_statuses()
                    .iter()
                    .map(|(chat_id, room)| {
                        serde_json::json!({
                            "chatId": chat_id,
                            "room": room.as_ref().map(chat2_json),
                            "state": self.doc_host.chat_sync_state(chat_id),
                        })
                    })
                    .collect();
                RpcReply::value(&serde_json::json!({
                    "deviceId": self.doc_host.device_id(),
                    "nowMs": crate::now_ms(),
                    "workspace": workspace.as_ref().map(room_json),
                    "chats": chats,
                    "resources": self.doc_host.sync_resources(),
                }))
            }
            methods::WATCH_CONNECTIVITY => Ok(RpcReply::Stream(watch_stream(
                self.doc_host.watch_connectivity(),
            ))),
            methods::WATCH_TRANSFERS => Ok(RpcReply::Stream(watch_stream(
                self.doc_host.watch_transfers(),
            ))),
            methods::WATCH_HELD_SENDS => Ok(RpcReply::Stream(watch_stream(
                self.doc_host.watch_held_sends(),
            ))),
            methods::REMOVE_HELD_SEND => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct RemoveHeldSendParams {
                    chat_id: String,
                    id: String,
                }
                let p: RemoveHeldSendParams = parse_params(params)?;
                let removed = self
                    .doc_host
                    .remove_held_send(&p.chat_id, &p.id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "removed": removed }))
            }
            methods::WATCH_WAITING_MESSAGES => {
                let p: ChatParams = parse_params(params)?;
                let (changes, held) = self
                    .doc_host
                    .watch_waiting_messages_async(&p.chat_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let host = self.doc_host.clone();
                let chat = p.chat_id;
                Ok(RpcReply::Stream(
                    futures::stream::unfold(
                        (changes, held, true),
                        move |(mut changes, mut held, first)| {
                            let host = host.clone();
                            let chat = chat.clone();
                            async move {
                                if !first {
                                    tokio::select! {
                                        changed = changes.changed() => changed.ok()?,
                                        changed = held.changed() => changed.ok()?,
                                    }
                                }
                                changes.borrow_and_update();
                                held.borrow_and_update();
                                let items = tokio::task::spawn_blocking(move || {
                                    host.waiting_messages(&chat).unwrap_or_default()
                                })
                                .await
                                .unwrap_or_default();
                                let value = serde_json::json!({ "items": items });
                                Some((value, (changes, held, false)))
                            }
                        },
                    )
                    .boxed(),
                ))
            }
            methods::WATCH_PREVIEWS => {
                let p: cielon_proto::WatchPreviewsParams = parse_params(params)?;
                if self
                    .workspace
                    .chat(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .is_none()
                {
                    return Err(RpcError::Failed("Project session not found".into()));
                }
                let previews = self
                    .previews
                    .as_ref()
                    .ok_or_else(|| RpcError::Failed("Preview discovery unavailable".into()))?;
                let catalog = previews.catalog().clone();
                let changes = catalog.subscribe();
                let chats = self.workspace.watch_chats();
                let workspace = self.workspace.clone();
                let shared_peer = cielon_rpc::caller().is_shared_peer();
                let stream = futures::stream::unfold(
                    (changes, chats, true, workspace, catalog, p.chat_id, shared_peer),
                    |(mut changes, mut chats, first, workspace, catalog, chat_id, shared_peer)| async move {
                        if !first {
                            tokio::select! {
                                result = changes.changed() => { if result.is_err() { return None; } }
                                result = chats.changed() => { if result.is_err() { return None; } }
                            }
                        }
                        let mut snapshot = changes.borrow_and_update().clone();
                        chats.borrow_and_update();
                        let chat = workspace.chat(&chat_id).ok().flatten();
                        let device = chat
                            .as_ref()
                            .map(|c| c.device_id.clone())
                            .unwrap_or_default();
                        snapshot.remote = device != catalog.device_id();
                        let cwd = chat.and_then(|c| c.cwd);
                        let cwd = cwd.map(|cwd| {
                            if snapshot.remote {
                                std::path::PathBuf::from(cwd)
                            } else {
                                std::path::PathBuf::from(&cwd)
                                    .canonicalize()
                                    .unwrap_or_else(|_| cwd.into())
                            }
                        });
                        snapshot.project_name = cwd
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .map(|s| s.to_string_lossy().into_owned());
                        snapshot.services.retain(|service| {
                            service.device_id == device
                                && service.zeron_owned
                                && if shared_peer {
                                    service.chat_id.as_deref() == Some(chat_id.as_str())
                                } else {
                                    service.chat_id.as_deref() == Some(chat_id.as_str())
                                        || cwd.as_ref().is_some_and(|cwd| {
                                            cwd == std::path::Path::new(&service.project_cwd)
                                        })
                                }
                        });
                        let value = serde_json::to_value(snapshot).ok()?;
                        Some((
                            value,
                            (changes, chats, false, workspace, catalog, chat_id, shared_peer),
                        ))
                    },
                );
                Ok(RpcReply::Stream(Box::pin(stream)))
            }
            methods::WATCH_CHATS if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.workspace.watch_chats(), "id"),
            )),
            methods::WATCH_CHATS => {
                Ok(RpcReply::Stream(watch_stream(self.workspace.watch_chats())))
            }
            methods::WATCH_SIDEBAR_PREFERENCES => Ok(RpcReply::Stream(watch_stream(
                self.workspace.watch_sidebar_preferences(),
            ))),
            methods::WATCH_DEVICES if wants_changes(&params) => Ok(RpcReply::Stream(
                keyed_changes_stream(self.workspace.watch_devices(), "id"),
            )),
            methods::WATCH_DEVICES => Ok(RpcReply::Stream(watch_stream(
                self.workspace.watch_devices(),
            ))),
            methods::WATCH_SPACES => Ok(RpcReply::Stream(watch_stream(
                self.workspace.watch_spaces(),
            ))),
            methods::WATCH_SESSIONS => {
                let merged = self
                    .workspace
                    .merged_sessions_watch(self.sessions.watch_sessions());
                if wants_changes(&params) {
                    return Ok(RpcReply::Stream(keyed_changes_stream(merged, "chatId")));
                }
                Ok(RpcReply::Stream(watch_stream(merged)))
            }
            methods::LOCAL_DEVICE => {
                RpcReply::value(&serde_json::json!({ "deviceId": self.doc_host.device_id() }))
            }
            methods::LOCAL_IMPORT_STATUS => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                let importer = self.local_importer()?.clone();
                let status = tokio::task::spawn_blocking(move || importer.status())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&status)
            }
            methods::PROMOTE_LOCAL_CHAT => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    chat_id: String,
                    #[serde(default)]
                    fork: bool,
                }
                let p: P = parse_params(params)?;
                let importer = self.local_importer()?.clone();
                let promoted = tokio::task::spawn_blocking(move || {
                    importer.import_single_chat(&p.chat_id, p.fork)
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(|e| RpcError::Failed(e.to_string()))?;
                let _ = self.doc_host.enqueue_wakeup(&promoted.chat_id);
                RpcReply::value(&promoted)
            }
            methods::IMPORT_LOCAL_WORKSPACE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied("local caller required".into()));
                }
                let importer = self.local_importer()?.clone();
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
                tokio::task::spawn_blocking(move || {
                    let emit = |event: crate::local_import::ImportEvent| {
                        if let Ok(item) = serde_json::to_value(&event) {
                            let _ = tx.send(item);
                        }
                    };
                    if let Err(err) = importer.run(emit) {
                        tracing::error!(error = %err, "local import failed");
                        let _ = tx.send(serde_json::json!({
                            "kind": "summary",
                            "importedChats": 0, "importedSpaces": 0,
                            "skippedChats": 0, "skippedSpaces": 0,
                            "journalsCopied": 0, "ledgerRowsMerged": 0,
                            "errors": [format!("{err}")],
                        }));
                    }
                });
                Ok(RpcReply::Stream(Box::pin(futures::stream::poll_fn(
                    move |cx| rx.poll_recv(cx),
                ))))
            }
            methods::UPDATE_STATUS => Ok(RpcReply::Stream(watch_stream(self.updater()?.watch()))),
            methods::APPLY_UPDATE => {
                let applied = self
                    .updater()?
                    .apply()
                    .await
                    .map_err(|e| RpcError::Failed(format!("{e:#}")))?;
                RpcReply::value(&serde_json::json!({
                    "ok": true,
                    "version": applied.version,
                    "updateId": applied.update_id,
                }))
            }
            methods::WATCH_HARNESS_UPDATES => {
                let coordinator = self.harness_updates()?;
                coordinator.recheck_changed_binaries_soon();
                Ok(RpcReply::Stream(watch_stream(coordinator.watch())))
            }
            methods::CHECK_HARNESS_UPDATES => {
                let p: HarnessUpdateParams = parse_params(params)?;
                let coordinator = self.harness_updates()?.clone();
                let statuses = tokio::spawn(async move {
                    if let Some(harness) = p.harness {
                        coordinator.check_one(harness).await?;
                    } else {
                        coordinator.check_all().await;
                    }
                    Ok::<_, String>(coordinator.snapshot())
                })
                .await
                .map_err(|error| {
                    RpcError::Failed(format!("agent update check task failed: {error}"))
                })?
                .map_err(RpcError::Failed)?;
                RpcReply::value(&statuses)
            }
            methods::APPLY_HARNESS_UPDATE => {
                let p: HarnessUpdateParams = parse_params(params)?;
                let harness = p
                    .harness
                    .ok_or_else(|| RpcError::BadParams("harness is required".into()))?;
                let version = self
                    .harness_updates()?
                    .apply(harness)
                    .await
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&serde_json::json!({ "ok": true, "version": version }))
            }
            methods::CANCEL_HARNESS_UPDATE => {
                let p: HarnessUpdateParams = parse_params(params)?;
                let harness = p
                    .harness
                    .ok_or_else(|| RpcError::BadParams("harness is required".into()))?;
                RpcReply::value(&serde_json::json!({
                    "cancelled": self.harness_updates()?.cancel(harness),
                }))
            }
            methods::DISMISS_HARNESS_UPDATE => {
                let p: DismissHarnessUpdateParams = parse_params(params)?;
                RpcReply::value(&self.harness_updates()?.dismiss(p.harness, p.version))
            }
            methods::SET_HARNESS_UPDATE_POLICY => {
                let p: SetHarnessUpdatePolicyParams = parse_params(params)?;
                RpcReply::value(&self.harness_updates()?.set_policy(p.harness, p.policy))
            }
            methods::MUTATE => {
                let mut p: MutateParams = parse_params(params)?;
                let mut provisioned_worktree_id: Option<String> = None;
                let mut provisioned_worktree_path: Option<String> = None;
                let mut provisioned_base_commit: Option<String> = None;
                let archive_sweep = match &p {
                    MutateParams::SetChatArchived {
                        chat_id,
                        archived: true,
                        reclaim_worktree_id,
                    } => Some((chat_id.clone(), reclaim_worktree_id.clone())),
                    _ => None,
                };
                // Enforce isolation consistency on CreateChat so Cloud/Remote tasks never
                // silently execute against the shared local checkout.
                if let MutateParams::CreateChat {
                    device_id,
                    cloud,
                    isolation,
                    ..
                } = &p
                {
                    match isolation {
                        Some(cielon_proto::TaskIsolation::Cloud) if !*cloud => {
                            return Err(RpcError::BadParams(
                                "isolation 'cloud' requires cloud=true".into(),
                            ));
                        }
                        Some(cielon_proto::TaskIsolation::Remote) if *cloud => {
                            return Err(RpcError::BadParams(
                                "isolation 'remote' cannot be combined with cloud=true".into(),
                            ));
                        }
                        Some(cielon_proto::TaskIsolation::Remote)
                            if device_id
                                .as_deref()
                                .is_none_or(|d| d == self.doc_host.device_id()) =>
                        {
                            return Err(RpcError::BadParams(
                                "isolation 'remote' requires a remote target deviceId".into(),
                            ));
                        }
                        _ => {}
                    }
                }
                // Adaptive worktree isolation for Navigator writing workers on the host device.
                if let MutateParams::CreateChat {
                    chat_id,
                    space_id,
                    device_id,
                    config,
                    branch,
                    cwd,
                    parent_chat_id,
                    cloud,
                    isolation,
                    ..
                } = &mut p
                    && !*cloud
                    && device_id
                        .as_deref()
                        .is_none_or(|d| d == self.doc_host.device_id())
                {
                    let is_read_only = config
                        .as_ref()
                        .is_some_and(|c| c.sandbox == cielon_proto::SandboxLevel::ReadOnly);
                    let wants_worktree = match isolation {
                        Some(cielon_proto::TaskIsolation::Worktree) if !is_read_only => {
                            if let Some(parent_id) = parent_chat_id.as_deref() {
                                self.record_pending_auto_writer(parent_id, chat_id);
                            }
                            true
                        }
                        Some(cielon_proto::TaskIsolation::Auto) if !is_read_only => {
                            parent_chat_id.as_deref().is_some_and(|parent_id| {
                                self.decide_auto_worktree_and_reserve(parent_id, chat_id)
                            })
                        }
                        Some(cielon_proto::TaskIsolation::Shared) | None if !is_read_only => {
                            if let Some(parent_id) = parent_chat_id.as_deref() {
                                self.record_pending_auto_writer(parent_id, chat_id);
                            }
                            false
                        }
                        _ => false,
                    };
                    if wants_worktree {
                        let base_dir = cwd.clone().or_else(|| {
                            space_id
                                .as_deref()
                                .and_then(|sid| self.workspace.space(sid).ok().flatten())
                                .map(|s| s.path)
                        });
                        if let Some(repo_dir) = base_dir
                            && self.repos.is_repo(std::path::Path::new(&repo_dir)).await
                        {
                            let base_branch = branch
                                .clone()
                                .filter(|b| !b.trim().is_empty())
                                .or_else(|| None);
                            let base_ref = match base_branch {
                                Some(b) => b,
                                None => self
                                    .repos
                                    .current_branch(std::path::Path::new(&repo_dir))
                                    .await
                                    .unwrap_or_else(|_| "HEAD".into()),
                            };
                            provisioned_base_commit = self
                                .repos
                                .head_sha(std::path::Path::new(&repo_dir))
                                .await
                                .ok()
                                .flatten();
                            if let Ok((wt, managed_id)) = self
                                .repos
                                .create_navigator_worktree(
                                    std::path::Path::new(&repo_dir),
                                    &base_ref,
                                )
                                .await
                            {
                                *cwd = Some(wt.path.clone());
                                *branch = Some(wt.branch);
                                provisioned_worktree_path = Some(wt.path);
                                if let Some(id) = managed_id {
                                    self.record_provisioned_worktree(chat_id, &id);
                                    provisioned_worktree_id = Some(id);
                                }
                            }
                        }
                    }
                }
                if let MutateParams::CreateChat {
                    chat_id,
                    space_id,
                    device_id,
                    config,
                    branch,
                    cwd,
                    parent_chat_id,
                    child_kind,
                    cloud,
                    cloud_reach,
                    cloud_scope,
                    kind,
                    navigator,
                    ..
                } = &p
                {
                    let cloud_scope = cloud_scope.unwrap_or_default();
                    if *cloud {
                        reject_peer_for_org(cloud_scope)?;
                    }
                    if let Some(host) = Box::pin(self.cloud_chat_host(
                        chat_id,
                        space_id.as_deref(),
                        device_id.as_deref(),
                        parent_chat_id.as_deref(),
                        *child_kind,
                        branch.as_deref().filter(|b| !b.is_empty()),
                        *cloud,
                        cloud_reach.filter(|_| cielon_rpc::caller().is_local()),
                        cloud_scope,
                        config.as_ref(),
                    ))
                    .await?
                    {
                    if host.row_written {
                        if *kind == cielon_proto::ChatKind::Navigator || navigator.is_some() {
                            let s = self.navigator_store().settings();
                            let mut nav = navigator.clone().unwrap_or_else(|| cielon_proto::NavigatorConfig {
                                crew_preset_id: Some(s.default_crew_preset_id.clone()),
                                worker_access: None,
                                require_reviewer: None,
                                ..Default::default()
                            });
                            nav.avatar = Some(cielon_proto::pick_navigator_avatar(
                                chat_id,
                                nav.avatar.as_deref(),
                                s.default_avatar.as_deref(),
                            ));
                            nav.name = cielon_proto::normalize_navigator_name(nav.name.as_deref());
                            nav.accent_hue = cielon_proto::normalize_navigator_hue(nav.accent_hue);
                            let _ = self.workspace.set_chat_navigator(chat_id, *kind, Some(&nav));
                        }
                        if let Some(parent) = parent_chat_id.as_deref() {
                            self.org_sync.register_share_child(chat_id, parent, None);
                        }
                        return RpcReply::value(&serde_json::json!({
                            "ok": true, "deviceId": host.device_id, "cwd": host.cwd,
                        }));
                    }
                    let failed = |e: crate::EngineError| RpcError::Failed(e.to_string());
                    let cwd = host.cwd.clone().or_else(|| cwd.clone());
                    let resolved_nav = if *kind == cielon_proto::ChatKind::Navigator {
                        let s = self.navigator_store().settings();
                        let mut nav = navigator.clone().unwrap_or_else(|| cielon_proto::NavigatorConfig {
                            crew_preset_id: Some(s.default_crew_preset_id.clone()),
                            worker_access: None,
                            require_reviewer: None,
                            ..Default::default()
                        });
                        nav.avatar = Some(cielon_proto::pick_navigator_avatar(
                            chat_id,
                            nav.avatar.as_deref(),
                            s.default_avatar.as_deref(),
                        ));
                        nav.name = cielon_proto::normalize_navigator_name(nav.name.as_deref());
                        nav.accent_hue = cielon_proto::normalize_navigator_hue(nav.accent_hue);
                        Some(nav)
                    } else {
                        navigator.clone().map(|mut nav| {
                            nav.name = cielon_proto::normalize_navigator_name(nav.name.as_deref());
                            nav.accent_hue = cielon_proto::normalize_navigator_hue(nav.accent_hue);
                            nav
                        })
                    };
                    self.workspace
                        .create_chat_hosted_with_kind(
                            chat_id,
                            space_id.as_deref(),
                            device_id.as_deref(),
                            Some(&host.device_id),
                            config.clone(),
                            cwd.clone(),
                            parent_chat_id.clone(),
                            *child_kind,
                            *kind,
                            resolved_nav,
                        )
                        .map_err(failed)?;
                    if let Some(branch) = branch.as_deref().filter(|b| !b.is_empty()) {
                        self.workspace
                            .set_chat_branch(chat_id, branch)
                            .map_err(failed)?;
                    }
                    if let Some(parent) = parent_chat_id.as_deref() {
                        self.org_sync.register_share_child(chat_id, parent, None);
                    }
                    return RpcReply::value(&serde_json::json!({
                        "ok": true, "deviceId": host.device_id, "cwd": cwd,
                    }));
                    }
                }
                let sidebar_pins = matches!(&p, MutateParams::ChangeSidebarPin { .. });
                let created = match &p {
                    MutateParams::CreateChat {
                        chat_id,
                        parent_chat_id,
                        ..
                    } => Some((chat_id.clone(), parent_chat_id.clone())),
                    _ => None,
                };
                if let Err(err) = self.mutate(p).await {
                    if let Some((chat_id, _)) = created.as_ref() {
                        self.clear_pending_auto_writer(chat_id);
                    }
                    if let (Some((chat_id, _)), Some(wt_id)) =
                        (created.as_ref(), provisioned_worktree_id.as_deref())
                    {
                        self.take_provisioned_worktree(chat_id, wt_id);
                        let _ = self
                            .reclaim_navigator_worktree_by_id(
                                wt_id,
                                provisioned_worktree_path.as_deref().map(std::path::Path::new),
                            )
                            .await;
                    }
                    return Err(err);
                }
                if let Some((archived_id, reclaim_worktree_id)) = archive_sweep {
                    self.clear_pending_auto_writer(&archived_id);
                    self.sweep_navigator_worktrees_on_archive(
                        &archived_id,
                        reclaim_worktree_id.as_deref(),
                    )
                    .await;
                }
                if let Some((chat_id, parent_chat_id)) = created
                    && let Ok(Some(chat)) = self.workspace.chat(&chat_id)
                {
                    if let Some(parent) = parent_chat_id.as_deref().or(chat.parent_chat_id.as_deref()) {
                        self.org_sync.register_share_child(&chat_id, parent, None);
                    }
                    // The caller's first send needs the host before the chat list
                    // catches up, or its files are uploaded to the wrong device.
                    return RpcReply::value(&serde_json::json!({
                        "ok": true,
                        "deviceId": chat.device_id,
                        "cwd": chat.cwd,
                        "branch": chat.branch,
                        "worktreeId": provisioned_worktree_id,
                        "newlyProvisionedWorktree": provisioned_worktree_id.is_some(),
                        "baseCommit": provisioned_base_commit,
                    }));
                }
                if sidebar_pins {
                    return RpcReply::value(&serde_json::json!({
                        "ok": true, "sidebarPreferences": self.workspace.sidebar_preferences_snapshot(),
                    }));
                }
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::WATCH_CHECKOUT_DIFFS => {
                let shared_root = cielon_rpc::caller()
                    .peer_grant()
                    .map(|grant| self.shared_checkout_root(grant))
                    .transpose()?;
                let interest = params
                    .get("chatId")
                    .and_then(|chat_id| chat_id.as_str())
                    .map(|chat_id| self.diff_sync.retain_chat(chat_id));
                let rx = self.diff_sync.watch_diffs();
                let stream = futures::stream::unfold(
                    (rx, false, interest, shared_root),
                    |(mut rx, emitted, interest, shared_root)| async move {
                        if emitted && rx.changed().await.is_err() {
                            return None;
                        }
                        let mut diffs = rx.borrow_and_update().clone();
                        if let Some(root) = &shared_root {
                            diffs.retain(|d| {
                                std::fs::canonicalize(&d.cwd).is_ok_and(|c| c.starts_with(root))
                            });
                        }
                        let value = serde_json::to_value(&diffs).ok()?;
                        Some((value, (rx, true, interest, shared_root)))
                    },
                );
                Ok(RpcReply::Stream(stream.boxed()))
            }
            methods::WATCH_WORKSPACE_GIT_STATUS => {
                let request: cielon_proto::WatchWorkspaceFilesRequest = parse_params(params)?;
                let workspace = self.workspace_files.resolve_target(&request.target).await?;
                let interest = match request.target.chat_id.as_deref() {
                    Some(chat_id) => vec![self.diff_sync.retain_chat(chat_id)],
                    None => self.diff_sync.retain_checkout(&workspace.root),
                };
                let rx = self.diff_sync.watch_git_statuses();
                let stream = futures::stream::unfold(
                    (rx, workspace.checkout_id, None, false),
                    |(mut rx, checkout_id, mut previous, mut emitted)| async move {
                        loop {
                            if emitted {
                                rx.changed().await.ok()?;
                            }
                            let next = rx
                                .borrow_and_update()
                                .iter()
                                .find(|s| s.checkout_id == checkout_id)
                                .cloned();
                            if !emitted || previous != next {
                                emitted = true;
                                previous = next.clone();
                                let value =
                                    serde_json::to_value(cielon_proto::WorkspaceGitStatusFrame {
                                        status: next,
                                    })
                                    .ok()?;
                                return Some((value, (rx, checkout_id, previous, emitted)));
                            }
                        }
                    },
                );
                Ok(RpcReply::Stream(
                    stream
                        .map(move |frame| {
                            let _held = &interest;
                            frame
                        })
                        .boxed(),
                ))
            }
            methods::WATCH_CHECKOUT_CHANGE_REQUEST => {
                let p: CheckoutChangeRequestParams = parse_params(params)?;
                let cwd = self.change_request_root(&p.cwd).await?;
                let stream = self
                    .change_requests
                    .watch_for_branch(&cwd, p.branch.as_deref())
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?
                    .filter_map(|status| async move { serde_json::to_value(status).ok() });
                Ok(RpcReply::Stream(stream.boxed()))
            }
            methods::GET_CHANGE_REQUEST_REPOSITORY => {
                #[derive(Deserialize)]
                struct P {
                    cwd: String,
                    #[serde(default)]
                    repository: Option<String>,
                }
                let p: P = parse_params(params)?;
                let cwd = self.change_request_root(&p.cwd).await?;
                let cwd = cwd.as_path();
                let resolver = crate::source_control::ChangeRequestResolver::new();
                let repository = match p.repository {
                    Some(repository) => {
                        resolver
                            .matching_repository_for_checkout(cwd, &repository, &self.github)
                            .await
                    }
                    None => resolver.repository_for_checkout(cwd).await,
                };
                RpcReply::value(&repository)
            }
            methods::LIST_CHANGE_REQUEST_PAGE => {
                #[derive(Deserialize)]
                struct P {
                    repository: String,
                    #[serde(default)]
                    filter: cielon_proto::ChangeRequestFilter,
                    #[serde(default)]
                    after: Option<String>,
                    #[serde(default)]
                    refresh: bool,
                    #[serde(default)]
                    cached: bool,
                }
                let p: P = parse_params(params)?;
                if !crate::source_control::valid_pr_repository(&p.repository) {
                    return Err(RpcError::BadParams("repository must be owner/repo".into()));
                }
                if p.after
                    .as_deref()
                    .is_some_and(|cursor| !crate::source_control::valid_page_cursor(cursor))
                {
                    return Err(RpcError::BadParams("invalid page cursor".into()));
                }
                let page = self
                    .github
                    .list_page(
                        &p.repository,
                        p.filter,
                        p.after.as_deref(),
                        p.refresh,
                        p.cached,
                    )
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&page)
            }
            methods::POST_CHANGE_REQUEST_REVIEW_COMMENT => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    #[serde(flatten)]
                    line: crate::source_control::ReviewLine,
                    body: String,
                }
                let p: P = parse_params(params)?;
                if !p.line.valid() {
                    return Err(RpcError::BadParams(
                        "A line comment needs a file, a line from 1, LEFT or RIGHT, and a 40-character commit".into(),
                    ));
                }
                if !crate::source_control::valid_comment_body(&p.body) {
                    return Err(RpcError::BadParams("Comment must contain 1–60000 bytes".into()));
                }
                let comment = self
                    .github
                    .post_review_comment(&p.url, &p.line, &p.body)
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&comment)
            }
            methods::REPLY_CHANGE_REQUEST_THREAD | methods::RESOLVE_CHANGE_REQUEST_THREAD => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    thread: String,
                    #[serde(default)]
                    body: String,
                    #[serde(default)]
                    resolved: Option<bool>,
                }
                let p: P = parse_params(params)?;
                if !crate::source_control::valid_node_id(&p.thread) {
                    return Err(RpcError::BadParams("Which review thread: its id".into()));
                }
                if method == methods::REPLY_CHANGE_REQUEST_THREAD {
                    if !crate::source_control::valid_comment_body(&p.body) {
                        return Err(RpcError::BadParams("Comment must contain 1–60000 bytes".into()));
                    }
                    let comment = self
                        .github
                        .reply_to_thread(&p.url, &p.thread, &p.body)
                        .await
                        .map_err(change_request_rpc_error)?;
                    return RpcReply::value(&comment);
                }
                let resolved = p.resolved.ok_or_else(|| RpcError::BadParams("resolved: true or false".into()))?;
                let now = self
                    .github
                    .set_thread_resolved(&p.url, &p.thread, resolved)
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "resolved": now }))
            }
            methods::POST_CHANGE_REQUEST_COMMENT => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    body: String,
                }
                let p: P = parse_params(params)?;
                if p.body.trim().is_empty() || p.body.len() > 60_000 {
                    return Err(RpcError::BadParams(
                        "Comment must contain 1–60000 bytes".into(),
                    ));
                }
                let comment = self
                    .github
                    .post_comment(&p.url, &p.body)
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&comment)
            }
            methods::GET_CHANGE_REQUEST | methods::GET_CHANGE_REQUEST_DIFF => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    url: String,
                    #[serde(default)]
                    refresh: bool,
                    #[serde(default)]
                    head_ref_oid: Option<String>,
                    #[serde(default)]
                    base_ref_oid: Option<String>,
                }
                let p: P = parse_params(params)?;
                let value = self
                    .github
                    .detail_request(
                        &p.url,
                        method == methods::GET_CHANGE_REQUEST_DIFF,
                        p.refresh,
                        p.head_ref_oid.as_deref(),
                        p.base_ref_oid.as_deref(),
                    )
                    .await
                    .map_err(change_request_rpc_error)?;
                RpcReply::value(&value)
            }
            methods::GET_CHECKOUT_DIFF => {
                Box::pin(async move {
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct P {
                        cwd: String,
                        #[serde(default)]
                        mode: String,
                        base_ref: Option<String>,
                        chat_id: Option<String>,
                        commit_sha: Option<String>,
                    }
                    let p: P = parse_params(params)?;
                    let identity = self
                        .repos
                        .checkout_identity(std::path::Path::new(&p.cwd))
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    let root = identity.root.as_path();
                    let snapshot = match p.mode.as_str() {
                        "branch" => {
                            let base_ref = p
                                .base_ref
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("baseRef required".into()))?;
                            let base = crate::diff_sync::merge_base(root, base_ref)
                                .await
                                .map_err(|e| RpcError::Failed(e.to_string()))?;
                            crate::diff_sync::capture_diff_against(&self.repos, root, Some(&base))
                                .await
                        }
                        "commit" => {
                            let sha = p
                                .commit_sha
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("commitSha required".into()))?;
                            crate::diff_sync::capture_commit_diff(&self.repos, root, sha).await
                        }
                        "turn" => {
                            let chat_id = p
                                .chat_id
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("chatId required".into()))?;
                            let snapshot = self
                                .diff_sync
                                .turn_snapshot(chat_id)
                                .filter(|s| s.root == identity.root)
                                .ok_or_else(|| RpcError::Failed("no turn recorded".into()))?;
                            crate::diff_sync::capture_turn_diff(&self.repos, root, &snapshot.tree)
                                .await
                        }
                        _ => crate::diff_sync::capture_diff(&self.repos, root).await,
                    }
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                    RpcReply::value(&cielon_proto::CheckoutDiff {
                        checkout_id: identity.id,
                        device_id: self.doc_host.device_id().to_string(),
                        cwd: identity.root.to_string_lossy().to_string(),
                        patch: snapshot.patch,
                        files: snapshot.files,
                        additions: snapshot.additions,
                        deletions: snapshot.deletions,
                        truncated: snapshot.truncated,
                        checksum: snapshot.checksum,
                        updated_at: chrono::Utc::now(),
                    })
                })
                .await
            }
            methods::DISCARD_WORKING_TREE => {
                Box::pin(async move {
                    let p: DiscardWorkingTreeParams = parse_params(params)?;
                    let chat = self
                        .workspace
                        .chat(&p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?
                        .ok_or_else(|| RpcError::Failed("chat not found".into()))?;
                    if chat.device_id != self.doc_host.device_id() {
                        return Err(RpcError::Failed("chat is not hosted by this device".into()));
                    }
                    let cwd = chat
                        .cwd
                        .as_deref()
                        .ok_or_else(|| RpcError::Failed("chat has no checkout".into()))?;
                    let identity = self
                        .repos
                        .checkout_identity(std::path::Path::new(cwd))
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    if identity.id != p.checkout_id {
                        return Err(RpcError::Failed(
                            "chat checkout changed since the confirmation was opened".into(),
                        ));
                    }

                    let chats = self.workspace.watch_chats().borrow().clone();
                    for candidate in chats {
                        if candidate.device_id != self.doc_host.device_id() {
                            continue;
                        }
                        let same_checkout =
                            if candidate.checkout_id.as_deref() == Some(identity.id.as_str()) {
                                true
                            } else if let Some(candidate_cwd) = candidate.cwd.as_deref() {
                                self.repos
                                    .checkout_identity(std::path::Path::new(candidate_cwd))
                                    .await
                                    .is_ok_and(|candidate_identity| {
                                        candidate_identity.id == identity.id
                                    })
                            } else {
                                false
                            };
                        if same_checkout
                            && self
                                .sessions
                                .session_status(&candidate.id)
                                .is_some_and(|session| {
                                    matches!(
                                        session.status,
                                        cielon_proto::SessionStatus::Working
                                            | cielon_proto::SessionStatus::AwaitingInput
                                    )
                                })
                        {
                            return Err(RpcError::Failed(
                                "an agent is active in this working tree".into(),
                            ));
                        }
                    }

                    let snapshot = self
                        .diff_sync
                        .discard_working_tree(&identity, &p.expected_checksum)
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    RpcReply::value(&serde_json::json!({
                        "ok": true,
                        "checksum": snapshot.checksum,
                    }))
                })
                .await
            }
            methods::GET_CHECKOUT_FILE_DIFF_TEXT => {
                Box::pin(async move {
                    let p: cielon_proto::GetCheckoutFileDiffTextRequest = parse_params(params)?;
                    let identity =
                        Box::pin(self.repos.checkout_identity(std::path::Path::new(&p.cwd)))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                    if identity.id != p.checkout_id {
                        return Err(RpcError::Failed("checkoutId does not match cwd".into()));
                    }
                    let root = identity.root.as_path();
                    let mut turn_snapshot = None;
                    let (snapshot, base, target) = match p.mode.as_str() {
                        "branch" => {
                            let base_ref = p
                                .base_ref
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("baseRef required".into()))?;
                            let base = Box::pin(crate::diff_sync::merge_base(root, base_ref))
                                .await
                                .map_err(|error| RpcError::Failed(error.to_string()))?;
                            let snapshot = Box::pin(crate::diff_sync::capture_diff_against(
                                &self.repos,
                                root,
                                Some(&base),
                            ))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                            (snapshot, base, None)
                        }
                        "commit" => {
                            let sha = p
                                .commit_sha
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("commitSha required".into()))?;
                            let base =
                                Box::pin(crate::diff_sync::commit_diff_base(root, sha)).await;
                            let snapshot = Box::pin(crate::diff_sync::capture_commit_diff(
                                &self.repos,
                                root,
                                sha,
                            ))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                            (snapshot, base, Some(sha.to_string()))
                        }
                        "turn" => {
                            let chat_id = p
                                .chat_id
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("chatId required".into()))?;
                            let turn = self
                                .diff_sync
                                .turn_snapshot(chat_id)
                                .filter(|snapshot| snapshot.root == identity.root)
                                .ok_or_else(|| RpcError::Failed("no turn recorded".into()))?;
                            let snapshot = Box::pin(crate::diff_sync::capture_turn_diff(
                                &self.repos,
                                root,
                                &turn.tree,
                            ))
                            .await
                            .map_err(|error| RpcError::Failed(error.to_string()))?;
                            let base = turn.tree.tree().to_string();
                            turn_snapshot = Some(turn.tree);
                            (snapshot, base, None)
                        }
                        _ => {
                            let base = Box::pin(crate::diff_sync::working_diff_base(root))
                                .await
                                .map_err(|error| RpcError::Failed(error.to_string()))?;
                            let snapshot =
                                Box::pin(crate::diff_sync::capture_diff(&self.repos, root))
                                    .await
                                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                            (snapshot, base, None)
                        }
                    };
                    let stale = || cielon_proto::CheckoutFileDiffText {
                        diff_checksum: p.diff_checksum.clone(),
                        old_text: None,
                        new_text: None,
                        old_content_hash: None,
                        new_content_hash: None,
                        binary: false,
                        truncated: false,
                        stale: true,
                    };
                    if snapshot.checksum != p.diff_checksum {
                        return RpcReply::value(&stale());
                    }
                    let file = snapshot
                        .files
                        .iter()
                        .find(|file| file.path == p.path)
                        .ok_or_else(|| {
                            RpcError::Failed("path is not part of diff snapshot".into())
                        })?;
                    let pair = Box::pin(crate::diff_sync::read_diff_file_text_at(
                        root,
                        &base,
                        turn_snapshot.as_ref(),
                        target.as_deref(),
                        file,
                    ))
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                    let current = match p.mode.as_str() {
                        "branch" => {
                            Box::pin(crate::diff_sync::capture_diff_against(
                                &self.repos,
                                root,
                                Some(&base),
                            ))
                            .await
                        }
                        "turn" => match turn_snapshot.as_ref() {
                            Some(turn) => {
                                Box::pin(crate::diff_sync::capture_turn_diff(
                                    &self.repos,
                                    root,
                                    turn,
                                ))
                                .await
                            }
                            None => Err(crate::EngineError::Other("no turn recorded".into())),
                        },
                        "commit" => {
                            let sha = p
                                .commit_sha
                                .as_deref()
                                .ok_or_else(|| RpcError::Failed("commitSha required".into()))?;
                            Box::pin(crate::diff_sync::capture_commit_diff(
                                &self.repos,
                                root,
                                sha,
                            ))
                            .await
                        }
                        _ => Box::pin(crate::diff_sync::capture_diff(&self.repos, root)).await,
                    }
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                    if current.checksum != p.diff_checksum {
                        return RpcReply::value(&stale());
                    }
                    RpcReply::value(&cielon_proto::CheckoutFileDiffText {
                        diff_checksum: p.diff_checksum,
                        old_text: pair.old_text,
                        new_text: pair.new_text,
                        old_content_hash: pair.old_content_hash,
                        new_content_hash: pair.new_content_hash,
                        binary: pair.binary,
                        truncated: pair.truncated,
                        stale: false,
                    })
                })
                .await
            }
            methods::LIST_REPOS => RpcReply::value(&self.repos.list().await),
            methods::ADD_REPO => {
                #[derive(Deserialize)]
                struct P {
                    path: String,
                }
                let p: P = parse_params(params)?;
                let repo = self
                    .repos
                    .add(&p.path)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&repo)
            }
            methods::LIST_GITHUB_REPOS => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct P {
                    query: Option<String>,
                    scope: cielon_proto::CloudScope,
                }
                let p: P = if params.is_null() {
                    P::default()
                } else {
                    parse_params(params)?
                };
                reject_peer_for_org(p.scope)?;
                let repos = match &self.credentials {
                    Some(broker) => broker
                        .list_github_repos(p.query.as_deref())
                        .await
                        .map_err(RpcError::Failed)?,
                    None => Box::pin(self.cloud_for(p.scope).github_repos(p.query.as_deref()))
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?,
                };
                RpcReply::value(&serde_json::json!({ "repos": repos }))
            }
            methods::CLONE_REPO => {
                #[derive(Deserialize)]
                struct P {
                    url: String,
                    #[serde(default)]
                    parent: Option<String>,
                }
                let p: P = parse_params(params)?;
                let no_credentials = match &self.credentials {
                    Some(broker) => broker.ensure_git_credentials().await.err(),
                    None => None,
                };
                let cloned = match p
                    .parent
                    .as_deref()
                    .filter(|parent| !parent.trim().is_empty())
                {
                    Some(parent) => self.repos.clone_repo_in(&p.url, parent).await,
                    None => self.repos.clone_repo(&p.url).await,
                };
                let repo = cloned.map_err(|e| {
                    let github = no_credentials
                        .map(|reason| format!(" (no GitHub access: {reason})"))
                        .unwrap_or_default();
                    RpcError::Failed(format!("{e}{github}"))
                })?;
                RpcReply::value(&repo)
            }
            methods::CREATE_REPO => {
                #[derive(Deserialize)]
                struct P {
                    name: String,
                }
                let p: P = parse_params(params)?;
                let repo = self
                    .repos
                    .create(&p.name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&repo)
            }
            methods::LIST_BRANCHES => {
                let p: RepoPathParams = parse_params(params)?;
                let branches = self
                    .repos
                    .branches(std::path::Path::new(&p.repo_path))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&branches)
            }
            methods::LIST_REFS => {
                let p: RepoPathParams = parse_params(params)?;
                let refs = self
                    .repos
                    .refs(std::path::Path::new(&p.repo_path))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&refs)
            }
            methods::LIST_GIT_HISTORY => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    cwd: String,
                    #[serde(default)]
                    cursor: usize,
                    #[serde(default = "default_git_history_limit")]
                    limit: usize,
                }
                fn default_git_history_limit() -> usize {
                    crate::repos::GIT_HISTORY_DEFAULT_LIMIT
                }
                let p: P = parse_params(params)?;
                let history = self
                    .repos
                    .history(std::path::Path::new(&p.cwd), p.cursor, p.limit)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&history)
            }
            methods::SEARCH_GIT_HISTORY => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    cwd: String,
                    query: String,
                    #[serde(default)]
                    cursor: usize,
                    #[serde(default = "default_git_history_search_limit")]
                    limit: usize,
                }
                fn default_git_history_search_limit() -> usize {
                    crate::repos::GIT_HISTORY_DEFAULT_LIMIT
                }
                let p: P = parse_params(params)?;
                let history = self
                    .repos
                    .search_history(std::path::Path::new(&p.cwd), &p.query, p.cursor, p.limit)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&history)
            }
            methods::RESOLVE_GIT_AVATARS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct P {
                    cwd: String,
                    authors: Vec<GitAvatarAuthor>,
                    #[serde(default)]
                    cursor: usize,
                    #[serde(default = "default_git_avatar_limit")]
                    limit: usize,
                }
                #[derive(Deserialize)]
                struct GitAvatarAuthor {
                    sha: String,
                    email: String,
                }
                fn default_git_avatar_limit() -> usize {
                    crate::repos::GIT_HISTORY_DEFAULT_LIMIT
                }
                let p: P = parse_params(params)?;
                let authors: Vec<_> = p
                    .authors
                    .into_iter()
                    .take(crate::repos::GIT_HISTORY_MAX_LIMIT)
                    .filter(|author| author.sha.len() <= 64 && author.email.len() <= 512)
                    .map(|author| (author.sha, author.email))
                    .collect();
                let avatar_paths = self
                    .repos
                    .history_avatar_urls(std::path::Path::new(&p.cwd), &authors, p.cursor, p.limit)
                    .await;
                let mut avatars = std::collections::HashMap::new();
                for (email, path) in avatar_paths {
                    if let Ok(bytes) = tokio::fs::read(path).await {
                        avatars.insert(
                            email,
                            base64::engine::general_purpose::STANDARD.encode(bytes),
                        );
                    }
                }
                RpcReply::value(&avatars)
            }
            methods::FETCH_ALL => {
                let p: RepoPathParams = parse_params(params)?;
                self.repos
                    .fetch_all(std::path::Path::new(&p.repo_path))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                self.diff_sync.sync_all();
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::SWITCH_REF => {
                let p: SwitchRefParams = parse_params(params)?;
                let branch = self
                    .repos
                    .switch_ref(std::path::Path::new(&p.repo_path), &p.ref_name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "branch": branch }))
            }
            methods::WORKTREE_STORAGE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::Failed(
                        "Manage storage on the owning device".into(),
                    ));
                }
                let request = parse_params(params)?;
                let root = self.repos.worktree_settings().effective_directory.into();
                let result = self
                    .repos
                    .storage()
                    .request(root, request)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&result)
            }
            methods::GET_WORKTREE_SETTINGS => RpcReply::value(&self.repos.worktree_settings()),
            methods::SET_WORKTREE_SETTINGS => {
                let settings: cielon_proto::WorktreeSettings = parse_params(params)?;
                let status = self
                    .repos
                    .set_worktree_settings(settings)
                    .await
                    .map_err(|error| RpcError::Failed(error.to_string()))?;
                RpcReply::value(&status)
            }
            methods::LIST_FOLDERS => {
                let p: ListFoldersParams = parse_params(params)?;
                let listing = self
                    .repos
                    .list_folders(p.path)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&listing)
            }
            methods::SEARCH_HOME_FOLDERS => {
                let request: cielon_proto::SearchHomeFoldersRequest = parse_params(params)?;
                if request.query.chars().count() > 256 {
                    return Err(RpcError::BadParams(
                        "SearchHomeFolders query must not exceed 256 characters".into(),
                    ));
                }
                let limit = request
                    .limit
                    .map_or(crate::repos::HOME_FOLDER_RESULTS, usize::from)
                    .min(crate::repos::HOME_FOLDER_MAX_RESULTS);
                let result = self
                    .repos
                    .search_home_folders(request.query, limit)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&result)
            }
            methods::RELEASE_HOME_FOLDER_SEARCH => {
                self.repos.release_home_folder_search();
                RpcReply::value(&serde_json::json!({}))
            }
            methods::LIST_DRIVES => {
                let drives = self
                    .repos
                    .list_drives()
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&cielon_proto::DriveListing { drives })
            }
            methods::SEARCH_FILES => {
                let p: FileSearchParams = parse_params(params)?;
                if p.query.chars().count() > 256 {
                    return Err(RpcError::BadParams(
                        "SearchFiles query must not exceed 256 characters".into(),
                    ));
                }
                let matches = tokio::time::timeout(FILE_SEARCH_RPC_TIMEOUT, async {
                    let root = self.file_search_root(&p).await?;
                    let featured_paths = match p.chat_id.as_deref().filter(|_| p.query.is_empty()) {
                        Some(chat_id) => self.featured_file_paths(chat_id).await,
                        None => Vec::new(),
                    };
                    self.repos
                        .search_files(root, p.query, featured_paths)
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))
                })
                .await
                .map_err(|_| RpcError::Failed("file search timed out".into()))??;
                RpcReply::value(&matches)
            }
            methods::LIST_WORKSPACE_DIRECTORY => {
                let request: cielon_proto::ListWorkspaceDirectoryRequest = parse_params(params)?;
                let page = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.list_directory(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace directory listing timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&page)
            }
            methods::SEARCH_WORKSPACE_FILES => {
                let request: cielon_proto::SearchWorkspaceFilesRequest = parse_params(params)?;
                let matches = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.search(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace file search timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&matches)
            }
            methods::SEARCH_WORKSPACE_CONTENT => {
                let request: cielon_proto::SearchWorkspaceContentRequest = parse_params(params)?;
                let result = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.search_content(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace content search timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&result)
            }
            methods::WARM_WORKSPACE_SEARCH => {
                let request: cielon_proto::WarmWorkspaceSearchRequest = parse_params(params)?;
                let result = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.warm_search(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace search warm-up timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&result)
            }
            methods::READ_WORKSPACE_IMAGE => {
                let request: cielon_proto::ReadWorkspaceImageRequest = parse_params(params)?;
                let chunk = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.read_image(request),
                )
                .await
                .map_err(|_| RpcError::Failed("Workspace image read timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&chunk)
            }
            methods::READ_WORKSPACE_FILE => {
                let request: cielon_proto::ReadWorkspaceFileRequest = parse_params(params)?;
                let file = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.read_file(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace file read timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&file)
            }
            methods::DELETE_WORKSPACE_ENTRY => {
                let request: cielon_proto::DeleteWorkspaceEntryRequest = parse_params(params)?;
                let outcome = self
                    .workspace_files
                    .delete_entry(request)
                    .await
                    .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::MOVE_WORKSPACE_ENTRY => {
                let request: cielon_proto::MoveWorkspaceEntryRequest = parse_params(params)?;
                let outcome = self
                    .workspace_files
                    .move_entry(request)
                    .await
                    .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::CREATE_WORKSPACE_ENTRY => {
                let request: cielon_proto::CreateWorkspaceEntryRequest = parse_params(params)?;
                let outcome = self
                    .workspace_files
                    .create_entry(request)
                    .await
                    .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::WRITE_WORKSPACE_FILE => {
                let request: cielon_proto::WriteWorkspaceFileRequest = parse_params(params)?;
                let outcome = tokio::time::timeout(
                    crate::workspace_files::WORKSPACE_FILE_RPC_TIMEOUT,
                    self.workspace_files.write_file(request),
                )
                .await
                .map_err(|_| RpcError::Failed("workspace file write timed out".into()))?
                .map_err(RpcError::from)?;
                RpcReply::value(&outcome)
            }
            methods::WATCH_WORKSPACE_FILES => {
                let request: cielon_proto::WatchWorkspaceFilesRequest = parse_params(params)?;
                let subscription = self
                    .workspace_files
                    .watch_files(request)
                    .await
                    .map_err(RpcError::from)?;
                let stream = futures::stream::unfold(subscription, |mut subscription| async move {
                    let changes = subscription.recv().await?;
                    let value = serde_json::to_value(changes).ok()?;
                    Some((value, subscription))
                });
                Ok(RpcReply::Stream(stream.boxed()))
            }
            methods::CREATE_WORKTREE => {
                let p: CreateWorktreeParams = parse_params(params)?;
                let setup_space = match p.space_id.as_deref() {
                    Some(space_id) => {
                        let space = self.local_project_action_space(space_id)?;
                        let space_root = std::fs::canonicalize(&space.path)
                            .map_err(|_| RpcError::Failed("Project root is unavailable".into()))?;
                        let repo_root = std::fs::canonicalize(&p.repo_path).map_err(|_| {
                            RpcError::Failed("Worktree repository is unavailable".into())
                        })?;
                        if space_root != repo_root {
                            return Err(RpcError::Failed(
                                "Worktree repository does not match project space".into(),
                            ));
                        }
                        Some((space, space_root))
                    }
                    None => None,
                };
                let worktree = self
                    .repos
                    .create_worktree(std::path::Path::new(&p.repo_path), &p.branch)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let mut outcome = CreateWorktreeOutcome {
                    worktree,
                    setup_action: None,
                    setup_error: None,
                };
                if let Some((space, project_root)) = setup_space {
                    match self
                        .project_actions
                        .setup_action(&space.id, std::path::Path::new(&space.path))
                    {
                        Ok(Some(action)) => {
                            let worktree_root = std::fs::canonicalize(&outcome.worktree.path)
                                .unwrap_or_else(|_| outcome.worktree.path.clone().into());
                            match crate::project_actions::launch_project_setup_action(
                                &self.terminals,
                                &action,
                                &project_root,
                                &worktree_root,
                                80,
                                24,
                            ) {
                                Ok(run) => outcome.setup_action = Some(run),
                                Err(err) => {
                                    tracing::warn!(
                                        space_id = %space.id,
                                        worktree = %outcome.worktree.path,
                                        error = %err,
                                        "failed to start project setup Action"
                                    );
                                    outcome.setup_error = Some(err.to_string());
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(
                                space_id = %space.id,
                                error = %err,
                                "failed to resolve project setup Action"
                            );
                            outcome.setup_error = Some(err.to_string());
                        }
                    }
                }
                RpcReply::value(&outcome)
            }
            methods::DELETE_WORKTREE => {
                let p: DeleteWorktreeParams = parse_params(params)?;
                self.repos
                    .delete_worktree(
                        std::path::Path::new(&p.repo_path),
                        std::path::Path::new(&p.worktree_path),
                    )
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::LIST_PROJECT_ACTIONS => {
                let p: ListProjectActionsParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let actions = self.project_actions.clone();
                let snapshot = tokio::task::spawn_blocking(move || {
                    actions.snapshot(&space.id, std::path::Path::new(&space.path))
                })
                .await
                .map_err(|err| RpcError::Failed(err.to_string()))?
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::UPSERT_PROJECT_ACTION => {
                let p: UpsertProjectActionParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let actions = self.project_actions.clone();
                let snapshot = tokio::task::spawn_blocking(move || {
                    actions.upsert(
                        &space.id,
                        std::path::Path::new(&space.path),
                        p.action_id.as_deref(),
                        p.action,
                    )
                })
                .await
                .map_err(|err| RpcError::Failed(err.to_string()))?
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::DELETE_PROJECT_ACTION => {
                let p: DeleteProjectActionParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let actions = self.project_actions.clone();
                let snapshot = tokio::task::spawn_blocking(move || {
                    actions.delete(&space.id, std::path::Path::new(&space.path), &p.action_id)
                })
                .await
                .map_err(|err| RpcError::Failed(err.to_string()))?
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::RUN_PROJECT_ACTION => {
                let p: RunProjectActionParams = parse_params(params)?;
                let space = self.local_project_action_space(&p.space_id)?;
                let chat = self
                    .workspace
                    .chat(&p.chat_id)
                    .map_err(|err| RpcError::Failed(err.to_string()))?
                    .ok_or_else(|| RpcError::Failed("Project chat not found".into()))?;
                if chat.device_id != self.doc_host.device_id() {
                    return Err(RpcError::Failed(
                        "Project chat belongs to another device".into(),
                    ));
                }
                if chat.space_id.as_deref() != Some(space.id.as_str()) {
                    return Err(RpcError::Failed(
                        "Project chat belongs to another space".into(),
                    ));
                }
                let cwd = chat
                    .cwd
                    .map(std::path::PathBuf::from)
                    .ok_or_else(|| RpcError::Failed("Project chat has no checkout".into()))?;
                let _access = self
                    .repos
                    .storage()
                    .for_path(&cwd, false)
                    .await
                    .map_err(engine_rpc_error)?;
                let checkout = self
                    .repos
                    .workspace_checkout(std::path::Path::new(&space.path), &cwd)
                    .await
                    .ok_or_else(|| {
                        RpcError::Failed("Project chat checkout is unavailable".into())
                    })?;
                let project_root = std::fs::canonicalize(&space.path)
                    .map_err(|_| RpcError::Failed("Project root is unavailable".into()))?;
                let action = self
                    .project_actions
                    .action(&space.id, std::path::Path::new(&space.path), &p.action_id)
                    .map_err(|err| RpcError::Failed(err.to_string()))?
                    .ok_or_else(|| RpcError::Failed("Project action not found".into()))?;
                let run = crate::project_actions::launch_project_action(
                    &self.terminals,
                    &action,
                    &project_root,
                    &checkout,
                    p.cols,
                    p.rows,
                )
                .map_err(|err| RpcError::Failed(err.to_string()))?;
                self.terminals
                    .associate_chat(&run.terminal.id, &p.chat_id)
                    .map_err(|err| RpcError::Failed(err.to_string()))?;
                RpcReply::value(&run)
            }
            methods::OPEN_TERMINAL => {
                let p: OpenTerminalParams = parse_params(params)?;
                let hosted = self
                    .workspace
                    .chat(&p.chat_id)
                    .ok()
                    .flatten()
                    .filter(|chat| chat.device_id == self.doc_host.device_id());
                let chat_cwd = hosted.as_ref().and_then(|chat| chat.cwd.clone());
                let space_cwd = canvas_space_id(&p.chat_id).and_then(|space_id| {
                    self.workspace
                        .space(space_id)
                        .ok()
                        .flatten()
                        .filter(|space| space.device_id == self.doc_host.device_id())
                        .map(|space| space.path)
                });
                let cwd = resolve_open_terminal_cwd(
                    p.cwd,
                    chat_cwd,
                    space_cwd,
                    &self.repos.scratch_root(),
                )
                .map_err(|error| RpcError::Failed(error.to_string()))?;
                let session = self
                    .terminals
                    .open(&cwd, p.cols, p.rows)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                if hosted.is_some() {
                    self.terminals
                        .associate_chat(&session.id, &p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                }
                RpcReply::value(&session)
            }
            methods::SUBSCRIBE_TERMINAL => {
                let p: SubscribeTerminalParams = parse_params(params)?;
                let rx = self
                    .terminals
                    .subscribe_viewer_bounded(&p.terminal_id, p.after_seq, !p.host_replies)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    let event = rx.recv().await?;
                    let value = serde_json::to_value(&event).ok()?;
                    Some((value, rx))
                });
                Ok(RpcReply::Stream(stream.boxed()))
            }
            methods::WRITE_TERMINAL => {
                let p: WriteTerminalParams = parse_params(params)?;
                match (p.client_id, p.input_seq) {
                    (Some(client), Some(seq)) => {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(&p.data)
                            .unwrap_or_else(|_| p.data.into_bytes());
                        self.terminals
                            .write_sequenced(&p.terminal_id, &client, seq, &bytes)
                            .map(|_| ())
                    }
                    _ => self.terminals.write(&p.terminal_id, &p.data),
                }
                .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::RESIZE_TERMINAL => {
                let p: ResizeTerminalParams = parse_params(params)?;
                self.terminals
                    .resize(&p.terminal_id, p.cols, p.rows)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::CLOSE_TERMINAL => {
                let p: TerminalIdParams = parse_params(params)?;
                let terminals = self.terminals.clone();
                let terminal_id = p.terminal_id;
                tokio::task::spawn_blocking(move || terminals.close(&terminal_id))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::RUN_COMMAND => {
                let p: RunCommandParams = parse_params(params)?;
                let chat_cwd = p
                    .chat_id
                    .as_deref()
                    .and_then(|chat| self.workspace.chat(chat).ok().flatten())
                    .filter(|chat| chat.device_id == self.doc_host.device_id())
                    .and_then(|chat| chat.cwd);
                let cwd =
                    resolve_open_terminal_cwd(p.cwd, chat_cwd, None, &self.repos.scratch_root())
                        .map_err(RpcError::Failed)?;
                if p.background {
                    let started = self
                        .commands
                        .start(&cwd, &p.command, p.chat_id.as_deref())
                        .map_err(RpcError::Failed)?;
                    if let Ok(value) = serde_json::to_value(&started) {
                        self.show_command(None, &value);
                    }
                    return RpcReply::value(&started);
                }
                let timeout = p
                    .timeout_ms
                    .map(Duration::from_millis)
                    .unwrap_or(crate::commands::DEFAULT_TIMEOUT);
                let outcome = self
                    .commands
                    .run(&cwd, &p.command, timeout)
                    .await
                    .map_err(RpcError::Failed)?;
                RpcReply::value(&outcome)
            }
            methods::READ_COMMAND_OUTPUT => {
                let p: CommandIdParams = parse_params(params)?;
                if p.tail {
                    return RpcReply::value(&self.commands.tail(&p.id).map_err(RpcError::Failed)?);
                }
                RpcReply::value(&self.commands.read(&p.id).map_err(RpcError::Failed)?)
            }
            methods::STOP_COMMAND => {
                let p: CommandIdParams = parse_params(params)?;
                RpcReply::value(&self.commands.stop(&p.id).await.map_err(RpcError::Failed)?)
            }
            methods::LIST_BACKGROUND_COMMANDS => {
                let chat = params.get("chatId").and_then(|c| c.as_str());
                RpcReply::value(&self.commands.list(chat))
            }
            methods::WATCH_BACKGROUND_COMMANDS => {
                let chat = params
                    .get("chatId")
                    .and_then(|c| c.as_str())
                    .unwrap_or_default();
                Ok(RpcReply::Stream(self.commands.watch(chat.to_owned())))
            }
            methods::TERMINAL_STATUS => {
                let p: TerminalIdParams = parse_params(params)?;
                let status = self
                    .terminals
                    .status(&p.terminal_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&status)
            }
            methods::LIST_AGENT_ACCOUNTS => {
                let p: ListAgentAccountsParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .list(p.force_usage.unwrap_or(false))
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::ACTIVATE_AGENT_ACCOUNT => {
                self.voice.retire();
                let p: AgentAccountParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .activate(p.harness, &p.account_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::FORGET_AGENT_ACCOUNT => {
                self.voice.retire();
                let p: AgentAccountParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .forget(p.harness, &p.account_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::ADD_AGENT_API_KEY => {
                if crate::runner::is_cloud_platform() {
                    return Err(RpcError::Failed(CLOUD_KEYS_IN_VAULT.into()));
                }
                if let cielon_rpc::Caller::Peer { device: Some(sender), .. } = cielon_rpc::caller()
                    && cielon_proto::is_cloud_device(&sender, "")
                {
                    return Err(RpcError::Failed(
                        "A Cloud machine can't add API keys to your computers — add the key here.".into(),
                    ));
                }
                let p: AddAgentApiKeyParams = serde_json::from_value(params)
                    .map_err(|_| RpcError::BadParams("expected {harness, provider, key}".into()))?;
                let snapshot = self
                    .agent_accounts
                    .add_key_at(p.harness, &p.provider, &p.key, p.name.as_deref(), p.base_url.as_deref())
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::RENAME_AGENT_ACCOUNT => {
                let p: RenameAgentAccountParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .rename_account(p.harness, &p.account_id, &p.name)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::CONSUME_CODEX_RESET_CREDIT => {
                let p: ConsumeCodexResetCreditParams = parse_params(params)?;
                let outcome = self
                    .agent_accounts
                    .consume_codex_reset_credit(&p.account_id, &p.credit_id, &p.idempotency_key)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&outcome)
            }
            methods::START_AGENT_LOGIN => {
                let p: StartAgentLoginParams = parse_params(params)?;
                let own_id = self.doc_host.device_id();
                let requester = p
                    .requester_device_id
                    .as_deref()
                    .filter(|requester| !requester.is_empty() && *requester != own_id);
                let start = self
                    .agent_accounts
                    .start_login_with(p.harness, p.provider.as_deref(), requester)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&start)
            }
            methods::RELAY_AGENT_LOGIN_CALLBACK => {
                #[derive(serde::Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    login_id: String,
                    requester_device_id: String,
                    path: String,
                }
                let p: Params = parse_params(params)?;
                let relayed = self
                    .agent_accounts
                    .relay_callback(&p.login_id, &p.requester_device_id, &p.path)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&relayed)
            }
            methods::COMPLETE_AGENT_LOGIN => {
                let p: CompleteAgentLoginParams = parse_params(params)?;
                let snapshot = self
                    .agent_accounts
                    .complete_login(&p.login_id, &p.code)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&snapshot)
            }
            methods::POLL_AGENT_LOGIN => {
                let p: LoginIdParams = parse_params(params)?;
                let poll = self
                    .agent_accounts
                    .poll_login(&p.login_id)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&poll)
            }
            methods::CANCEL_AGENT_LOGIN => {
                let p: LoginIdParams = parse_params(params)?;
                self.agent_accounts.cancel_login(&p.login_id);
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::UPLOAD_CHUNK => {
                let p: UploadChunkParams = parse_params(params)?;
                let uploads = self.uploads.clone();
                let peer_owner = cielon_rpc::caller().peer_grant().map(|grant| {
                    crate::uploads::PeerUploadOwner {
                        org_id: grant.org_id.clone(),
                        chat_id: grant.root_chat_id.clone(),
                        user_id: grant.user_id.clone(),
                    }
                });
                tokio::task::spawn_blocking(move || match peer_owner {
                    Some(owner) => uploads.append_for_peer(&owner, &p.upload_id, &p.data, p.seq),
                    None => uploads.append(&p.upload_id, &p.data, p.seq),
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::UPLOAD_COMMIT => {
                let p: UploadCommitParams = parse_params(params)?;
                let uploads = self.uploads.clone();
                let peer_owner = cielon_rpc::caller().peer_grant().map(|grant| {
                    crate::uploads::PeerUploadOwner {
                        org_id: grant.org_id.clone(),
                        chat_id: grant.root_chat_id.clone(),
                        user_id: grant.user_id.clone(),
                    }
                });
                let path = tokio::task::spawn_blocking(move || match peer_owner {
                    Some(owner) => uploads.commit_for_peer(&owner, &p.upload_id, &p.file_name),
                    None => uploads.commit(&p.upload_id, &p.file_name),
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(engine_rpc_error)?;
                self.doc_host.kick_drains();
                RpcReply::value(&serde_json::json!({ "path": path }))
            }
            methods::READ_ATTACHMENT_CHUNK => {
                let p: ReadAttachmentChunkParams = parse_params(params)?;
                let roots: Vec<std::path::PathBuf> =
                    if let Some(grant) = cielon_rpc::caller().peer_grant() {
                        let chat_id = p.chat_id.as_deref().ok_or_else(|| {
                            RpcError::PermissionDenied(
                                "ReadAttachmentChunk requires chatId in shared session".into(),
                            )
                        })?;
                        self.ensure_shared_chat_scope(chat_id, grant)?;
                        let checkout_root = self.shared_checkout_root(grant)?;
                        let mut shared_roots = vec![checkout_root.clone()];
                        if let Ok(Some(host_chat)) = self.workspace.chat(&grant.chat_id)
                            && let Some(raw_cwd) = host_chat.cwd.as_deref().map(str::trim)
                            && !raw_cwd.is_empty()
                            && std::fs::canonicalize(raw_cwd).ok().as_ref() == Some(&checkout_root)
                        {
                            shared_roots.push(std::path::PathBuf::from(raw_cwd));
                        }
                        shared_roots
                    } else {
                        self.workspace
                            .read_chats()
                            .unwrap_or_default()
                            .into_iter()
                            .filter_map(|chat| chat.cwd)
                            .map(std::path::PathBuf::from)
                            .collect()
                    };
                let uploads = self.uploads.clone();
                let chunk = tokio::task::spawn_blocking(move || {
                    uploads.read_chunk(&p.path, p.offset, &roots)
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&chunk)
            }
            methods::READ_CHAT_IMAGE_CHUNK => {
                let p: ReadChatImageChunkParams = parse_params(params)?;
                let root = self.chat_image_root(&p.chat_id)?;
                let chunk = tokio::task::spawn_blocking(move || {
                    crate::uploads::read_chat_image_chunk(&p.path, p.offset, &root)
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(|e| RpcError::BadParams(e.to_string()))?;
                RpcReply::value(&chunk)
            }
            methods::READ_TOOL_OUTPUT => {
                let p: ReadToolOutputParams = parse_params(params)?;
                let chat_id = crate::tool_output::journal_chat(&p.chat_id);
                let chat = self
                    .workspace
                    .chat(chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .ok_or_else(|| RpcError::BadParams("chat not found".into()))?;
                if chat.device_id != self.doc_host.device_id() {
                    return Err(RpcError::BadParams("chat belongs to another device".into()));
                }
                use crate::tool_output::ToolOutputError as E;
                let chunk = self
                    .sessions
                    .read_tool_output(&p.chat_id, &p.tool_id, p.execution_key.as_deref(), p.offset)
                    .await
                    .map_err(|e| match e {
                        E::NotACommand | E::BadOffset => RpcError::BadParams(e.to_string()),
                        E::NotAvailable => RpcError::Capability(
                            capability_errors::TOOL_OUTPUT_UNAVAILABLE.into(),
                        ),
                        E::NotFinished => RpcError::Capability(
                            capability_errors::TOOL_OUTPUT_NOT_FINISHED.into(),
                        ),
                        E::Journal(err) => RpcError::Failed(err.to_string()),
                    })?;
                RpcReply::value(&chunk)
            }
            methods::PUBLISH_VISUAL => {
                let p: PublishVisualParams = parse_params(params)?;
                let title: String = p
                    .title
                    .trim()
                    .chars()
                    .take(cielon_proto::VISUAL_MAX_TITLE_CHARS)
                    .collect();
                if title.is_empty() {
                    return Err(RpcError::BadParams("title is empty".into()));
                }
                if p.script.trim().is_empty() || p.script.len() > cielon_proto::VISUAL_MAX_BYTES {
                    return Err(RpcError::BadParams(format!(
                        "script must be 1 to {} bytes",
                        cielon_proto::VISUAL_MAX_BYTES
                    )));
                }
                if !self.sessions.has_run(&p.chat_id) {
                    return Err(no_turn_for_visual());
                }
                let id = format!("v:{}", crate::new_id());
                let assets = decode_visual_assets(&p.assets)?;
                let uploads = self.uploads.clone();
                let (stored_id, script) = (id.clone(), p.script);
                let (path, report) = tokio::task::spawn_blocking(move || {
                    let files = cielon_visual::Assets::new(
                        assets
                            .iter()
                            .map(|(name, bytes)| (name.clone(), bytes.as_slice().into()))
                            .collect(),
                    );
                    let checked = cielon_visual::check_with_assets(
                        &script,
                        cielon_visual::seed_for(&stored_id),
                        files,
                    );
                    let report = checked
                        .map_err(|e| RpcError::BadParams(format!("visual script failed: {e}")))?;
                    uploads
                        .store_visual_assets(&stored_id, &assets)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    let path = uploads.store_visual(&stored_id, &script).map_err(|e| {
                        uploads.remove_visual(&stored_id);
                        RpcError::Failed(e.to_string())
                    })?;
                    Ok::<_, RpcError>((path, report))
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))??;
                let event = AgentEvent::Visual {
                    id: id.clone(),
                    path: path.clone(),
                    title: title.clone(),
                };
                if !self.sessions.inject_event(&p.chat_id, event) {
                    self.uploads.remove_visual(&id);
                    return Err(no_turn_for_visual());
                }
                RpcReply::value(&serde_json::json!({
                    "id": id,
                    "title": title,
                    "checkedInteractions": report.interactions,
                    "printed": report.logs,
                }))
            }
            methods::PUBLISH_IMAGE => {
                use base64::Engine as _;
                let p: PublishImageParams = parse_params(params)?;
                if !self.sessions.has_run(&p.chat_id) {
                    return Err(no_turn_for("show_image"));
                }
                if p.data.len() > cielon_proto::IMAGE_MAX_BYTES.div_ceil(3) * 4 {
                    return Err(RpcError::BadParams(format!(
                        "an image is at most {} MB",
                        cielon_proto::IMAGE_MAX_BYTES / (1024 * 1024)
                    )));
                }
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&p.data)
                    .map_err(|e| RpcError::BadParams(format!("image data is not base64: {e}")))?;
                let id = format!("img:{}", crate::new_id());
                let uploads = self.uploads.clone();
                let (stored_id, name) = (id.clone(), p.name);
                let image = tokio::task::spawn_blocking(move || {
                    uploads.store_shown_image(&stored_id, &name, &bytes)
                })
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .map_err(|e| RpcError::BadParams(e.to_string()))?;
                let event = AgentEvent::GeneratedImage {
                    id: id.clone(),
                    path: image.path.clone(),
                    name: image.name.clone(),
                    mime_type: image.mime_type.clone(),
                };
                if !self.sessions.inject_event(&p.chat_id, event) {
                    let _ = std::fs::remove_file(&image.path);
                    return Err(no_turn_for("show_image"));
                }
                RpcReply::value(&serde_json::json!({
                    "id": id,
                    "name": image.name,
                    "mimeType": image.mime_type,
                    "bytes": image.size,
                }))
            }
            methods::FETCH_TOOL_BLOB => {
                let p: FetchToolBlobParams = parse_params(params)?;
                let text = self
                    .doc_host
                    .fetch_tool_blob(&p.blob_ref)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                RpcReply::value(&serde_json::json!({ "text": text }))
            }
            methods::WATCH_SHARED_CHATS
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Agent { .. }) =>
            {
                // MCP only needs one snapshot. Do not leave a subscription to the
                // owner's future feed or share-removal events open across turns.
                let mut feed = self.org_sync.shares_feed_snapshot();
                if let Some(origin) = agent_origin {
                    feed.shares.retain_mut(|share| {
                        if share.chat_id != origin.share_chat_id {
                            return false;
                        }
                        // The cached role is the host's. Compute the actor's role
                        // from the ACL before applying any MCP filters.
                        share.role = cielon_proto::ShareRole::Unknown;
                        share.role = share.effective_role(Some(&origin.user_id));
                        share.role != cielon_proto::ShareRole::Unknown
                    });
                    feed.error = None;
                }
                let snapshot = serde_json::json!(feed);
                Ok(RpcReply::Stream(futures::stream::iter([snapshot]).boxed()))
            }
            methods::WATCH_SHARED_CHATS => Ok(RpcReply::Stream(shared_chats_stream(
                self.org_sync.watch_shares_feed(),
                self.org_sync.subscribe_share_removals(),
            ))),
            methods::WATCH_ORG_INBOX => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "WatchOrgInbox is not permitted for peers".into(),
                    ));
                }
                Ok(RpcReply::Stream(watch_stream(
                    self.org_sync.watch_inbox_feed(),
                )))
            }
            methods::LIST_ORG_NOTIFICATIONS => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "ListOrgNotifications is not permitted for peers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    #[serde(default)]
                    limit: Option<u32>,
                    #[serde(default)]
                    before_created_at: Option<i64>,
                    #[serde(default)]
                    before_id: Option<String>,
                    #[serde(default)]
                    unread_only: bool,
                    #[serde(default)]
                    kind: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let page = self
                    .org_sync
                    .list_notifications(
                        p.limit.unwrap_or(50),
                        p.before_created_at,
                        p.before_id.as_deref(),
                        p.unread_only,
                        p.kind.as_deref(),
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&page)
            }
            methods::MARK_ORG_NOTIFICATION_READ => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "MarkOrgNotificationRead is not permitted for peers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    id: String,
                }
                let p: Params = parse_params(params)?;
                let res = self
                    .org_sync
                    .mark_notification_read(&p.id)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&res)
            }
            methods::MARK_ALL_ORG_NOTIFICATIONS_READ => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "MarkAllOrgNotificationsRead is not permitted for peers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    #[serde(default)]
                    chat_id: Option<String>,
                    #[serde(default)]
                    kind: Option<String>,
                    #[serde(default)]
                    up_to_created_at: Option<i64>,
                }
                let p: Params = parse_params(params)?;
                let res = self
                    .org_sync
                    .mark_all_notifications_read(
                        p.chat_id.as_deref(),
                        p.kind.as_deref(),
                        p.up_to_created_at,
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&res)
            }
            methods::LIST_CHAT_VISITS => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "ListChatVisits is not permitted for peers".into(),
                    ));
                }
                let visits = self
                    .org_sync
                    .list_chat_visits()
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "visits": visits }))
            }
            methods::RECORD_CHAT_VISIT => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "RecordChatVisit is not permitted for peers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    #[serde(default)]
                    visited_at: Option<i64>,
                    #[serde(default)]
                    last_message_id: Option<String>,
                    #[serde(default)]
                    last_comment_seq: u64,
                    #[serde(default)]
                    last_reaction_seq: u64,
                }
                let p: Params = parse_params(params)?;
                let visit = self
                    .org_sync
                    .record_chat_visit(
                        &p.chat_id,
                        p.visited_at,
                        p.last_message_id.as_deref(),
                        p.last_comment_seq,
                        p.last_reaction_seq,
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "visit": visit }))
            }
            methods::GET_ORG_POLICIES => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "GetOrgPolicies is not permitted for peers".into(),
                    ));
                }
                RpcReply::value(&serde_json::json!({
                    "orgId": self.org_sync.active_org_id(),
                    "state": self.org_sync.shares_feed_snapshot().state,
                    "policies": self.org_sync.policies_snapshot(),
                    "features": self.org_sync.features(),
                }))
            }
            methods::GET_CHAT_SHARE => {
                if matches!(cielon_rpc::caller(), cielon_rpc::Caller::Peer { .. }) {
                    return Err(RpcError::PermissionDenied(
                        "GetChatShare is not permitted for peers".into(),
                    ));
                }
                let p: ChatParams = parse_params(params)?;
                if let cielon_rpc::Caller::Agent { chat } = cielon_rpc::caller() {
                    let Some(calling_chat) = chat.as_deref().filter(|c| !c.trim().is_empty()) else {
                        return Err(RpcError::PermissionDenied(
                            "Cannot verify the originating chat".into(),
                        ));
                    };
                    if let Some(origin) = agent_origin {
                        if p.chat_id != origin.share_chat_id {
                            return Err(RpcError::PermissionDenied(
                                "GetChatShare is restricted to the calling chat's share".into(),
                            ));
                        }
                        let share = self.org_sync.share_for(&origin.share_chat_id).and_then(|mut s| {
                            s.role = cielon_proto::ShareRole::Unknown;
                            s.role = s.effective_role(Some(&origin.user_id));
                            (s.role != cielon_proto::ShareRole::Unknown).then_some(s)
                        });
                        return RpcReply::value(&serde_json::json!({ "share": share }));
                    }
                    let chats = self.workspace.read_chats().unwrap_or_default();
                    let in_scope = p.chat_id == calling_chat
                        || self.chat_has_ancestor(&p.chat_id, calling_chat, &chats)
                        || cielon_proto::voice::is_orchestrator_chat(calling_chat);
                    if !in_scope {
                        return Err(RpcError::PermissionDenied(
                            "GetChatShare is restricted to the calling chat".into(),
                        ));
                    }
                }
                let share = match self.org_sync.get_share(&p.chat_id).await {
                    Ok(share) => share,
                    Err(crate::EngineError::Other(msg))
                        if msg == "edge is not configured" || msg == "no active organization" =>
                    {
                        self.org_sync.share_for(&p.chat_id)
                    }
                    Err(err) => return Err(engine_rpc_error(err)),
                };
                RpcReply::value(&serde_json::json!({ "share": share }))
            }
            methods::UPDATE_CHAT_SHARE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied(
                        "UpdateChatShare is not permitted for non-local callers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    #[serde(default)]
                    root_chat_id: Option<String>,
                    #[serde(default)]
                    host_device_id: Option<String>,
                    #[serde(default)]
                    host_kind: Option<cielon_proto::SessionHostKind>,
                    #[serde(default)]
                    space_id: Option<String>,
                    #[serde(default)]
                    repo_id: Option<String>,
                    #[serde(default)]
                    github_repo: Option<String>,
                    #[serde(default)]
                    branch: Option<String>,
                    #[serde(default)]
                    title: Option<String>,
                    org_role: cielon_proto::OrgShareRole,
                    #[serde(default)]
                    confirm_local_driver: bool,
                    #[serde(default)]
                    local_terminal_opt_in: Option<bool>,
                    #[serde(default)]
                    local_write_opt_in: Option<bool>,
                    #[serde(default)]
                    owner_only_approvals: Option<bool>,
                    #[serde(default)]
                    frozen: Option<bool>,
                    #[serde(default)]
                    archived: Option<bool>,
                    #[serde(default)]
                    members: Option<Vec<serde_json::Value>>,
                    #[serde(default)]
                    harness: Option<HarnessId>,
                }
                let explicit_owner_driven_reason = params
                    .get("ownerDrivenReason")
                    .and_then(serde_json::Value::as_str)
                    .filter(|reason| !reason.trim().is_empty())
                    .map(str::to_owned);
                let p: Params = parse_params(params)?;
                let chat = self.workspace.chat(&p.chat_id).ok().flatten();
                let existing_share = self.org_sync.share_for(&p.chat_id);
                let root_chat_id = p.root_chat_id.unwrap_or_else(|| {
                    chat.as_ref()
                        .and_then(|c| c.parent_chat_id.clone())
                        .unwrap_or_else(|| p.chat_id.clone())
                });
                let host_device_id = p
                    .host_device_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        chat.as_ref()
                            .map(|c| c.device_id.clone())
                            .or_else(|| {
                                existing_share
                                    .as_ref()
                                    .map(|s| s.host_device_id.clone())
                                    .filter(|s| !s.is_empty())
                            })
                            .unwrap_or_else(|| self.doc_host.device_id().to_string())
                    });
                let host_kind = if cielon_proto::is_org_cloud_device(&host_device_id) {
                    cielon_proto::SessionHostKind::OrgCloud
                } else if cielon_proto::is_cloud_device(&host_device_id, "") {
                    cielon_proto::SessionHostKind::PersonalCloud
                } else if let Some(c) = chat.as_ref()
                    && cielon_proto::is_org_cloud_device(&c.device_id)
                {
                    cielon_proto::SessionHostKind::OrgCloud
                } else if let Some(c) = chat.as_ref()
                    && cielon_proto::is_cloud_device(&c.device_id, "")
                {
                    cielon_proto::SessionHostKind::PersonalCloud
                } else {
                    p.host_kind
                        .or_else(|| {
                            existing_share
                                .as_ref()
                                .filter(|s| s.host_device_id == host_device_id)
                                .map(|s| s.host_kind)
                        })
                        .unwrap_or(cielon_proto::SessionHostKind::Local)
                };
                let space_id = p
                    .space_id
                    .or_else(|| chat.as_ref().and_then(|c| c.space_id.clone()));
                let branch = p
                    .branch
                    .or_else(|| chat.as_ref().and_then(|c| c.branch.clone()));
                let title = p.title.unwrap_or_else(|| {
                    chat.as_ref()
                        .and_then(|c| c.title.clone().or_else(|| c.last_message_preview.clone()))
                        .unwrap_or_default()
                });
                let mut payload = serde_json::json!({
                    "rootChatId": root_chat_id,
                    "hostDeviceId": host_device_id,
                    "hostKind": host_kind,
                    "title": title,
                    "orgRole": p.org_role,
                });
                if let Some(v) = space_id {
                    payload["spaceId"] = serde_json::json!(v);
                }
                if let Some(v) = p.repo_id {
                    payload["repoId"] = serde_json::json!(v);
                }
                if let Some(v) = p.github_repo {
                    payload["githubRepo"] = serde_json::json!(v);
                }
                if let Some(v) = branch {
                    payload["branch"] = serde_json::json!(v);
                }
                if p.confirm_local_driver {
                    payload["confirmLocalDriver"] = serde_json::json!(true);
                }
                if let Some(v) = p.local_terminal_opt_in {
                    payload["localTerminalOptIn"] = serde_json::json!(v);
                }
                if let Some(v) = p.local_write_opt_in {
                    payload["localWriteOptIn"] = serde_json::json!(v);
                }
                if let Some(v) = p.owner_only_approvals {
                    payload["ownerOnlyApprovals"] = serde_json::json!(v);
                }
                if let Some(v) = p.frozen {
                    payload["frozen"] = serde_json::json!(v);
                }
                if let Some(v) = p.archived {
                    payload["archived"] = serde_json::json!(v);
                } else if chat.as_ref().is_some_and(|c| c.archived) {
                    payload["archived"] = serde_json::json!(true);
                }
                if let Some(v) = p.members {
                    payload["members"] = serde_json::json!(v);
                }
                if let Some(reason_val) = explicit_owner_driven_reason
                    && host_kind != cielon_proto::SessionHostKind::OrgCloud
                {
                    payload["ownerDrivenReason"] = serde_json::Value::String(reason_val);
                } else if host_kind != cielon_proto::SessionHostKind::OrgCloud {
                    let is_local_host = !self.doc_host.device_id().is_empty()
                        && host_device_id == self.doc_host.device_id()
                        && (chat.is_some()
                            || existing_share
                                .as_ref()
                                .is_none_or(|s| s.host_device_id == self.doc_host.device_id()));
                    if is_local_host {
                        let harness = self
                            .known_chat_harness(&p.chat_id, chat.as_ref(), p.harness)
                            .unwrap_or_else(|| self.doc_host.harness_for(&p.chat_id));
                        let reason = self
                            .doc_host
                            .owner_driven_reason_for_chat(&p.chat_id, host_kind, harness)
                            .await;
                        payload["ownerDrivenReason"] = match reason {
                            Some(reason) => serde_json::Value::String(reason.to_owned()),
                            None => serde_json::Value::Null,
                        };
                    } else if host_kind == cielon_proto::SessionHostKind::PersonalCloud
                        && existing_share
                            .as_ref()
                            .is_none_or(|s| s.role == cielon_proto::ShareRole::Owner)
                    {
                        let reason = match self.known_chat_harness(&p.chat_id, chat.as_ref(), p.harness) {
                            Some(harness) => {
                                let cloud = self.cloud_for(cielon_proto::CloudScope::Personal);
                                crate::cloud_accounts::personal_cloud_owner_driven_reason(&cloud, harness).await
                            }
                            None => Some(crate::doc_host::OWNER_DRIVEN_REASON_UNVERIFIED),
                        };
                        payload["ownerDrivenReason"] = serde_json::json!(reason);
                    }
                }
                let share = self
                    .org_sync
                    .update_share(&p.chat_id, payload)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "share": share }))
            }
            methods::DELETE_CHAT_SHARE => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied(
                        "DeleteChatShare is not permitted for non-local callers".into(),
                    ));
                }
                let p: ChatParams = parse_params(params)?;
                self.org_sync
                    .delete_share(&p.chat_id)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::ADD_CHAT_SHARE_MEMBER => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied(
                        "AddChatShareMember is not permitted for non-local callers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    user_id: String,
                    #[serde(default)]
                    confirm_local_driver: bool,
                    role: cielon_proto::ShareRole,
                }
                let p: Params = parse_params(params)?;
                let share = self
                    .org_sync
                    .add_member(&p.chat_id, &p.user_id, p.role, p.confirm_local_driver)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "share": share }))
            }
            methods::REMOVE_CHAT_SHARE_MEMBER => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied(
                        "RemoveChatShareMember is not permitted for non-local callers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    user_id: String,
                }
                let p: Params = parse_params(params)?;
                let share = self
                    .org_sync
                    .remove_member(&p.chat_id, &p.user_id)
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&serde_json::json!({ "share": share }))
            }
            methods::WATCH_CHAT_PRESENCE => {
                let p: ChatParams = parse_params(params)?;
                let handle = self
                    .doc_host
                    .open_async(&p.chat_id)
                    .await
                    .map_err(engine_rpc_error)?;
                Ok(RpcReply::Stream(chat_presence_stream(
                    handle,
                    self.doc_host.edge_config().is_some(),
                )))
            }
            methods::SET_CHAT_PRESENCE => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    state: cielon_proto::PresenceState,
                }
                let raw_viewport = params.as_object().and_then(|o| o.get("viewport")).cloned();
                let raw_pointer = params.as_object().and_then(|o| o.get("pointer")).cloned();
                let open_door = params
                    .as_object()
                    .and_then(|o| o.get("openDoor").or_else(|| o.get("open_door")))
                    .and_then(|v| v.as_bool());
                let raw_typing_draft = params
                    .as_object()
                    .and_then(|o| o.get("typingDraft").or_else(|| o.get("typing_draft")))
                    .cloned();
                let p: Params = parse_params(params)?;
                let viewport = match raw_viewport {
                    None => None,
                    Some(serde_json::Value::Null) => Some(None),
                    Some(val) => Some(Some(
                        serde_json::from_value::<cielon_proto::PresenceViewport>(val).map_err(
                            |e| RpcError::BadParams(format!("invalid viewport: {e}")),
                        )?,
                    )),
                };
                let pointer = match raw_pointer {
                    None => None,
                    Some(serde_json::Value::Null) => Some(None),
                    Some(val) => Some(Some(
                        serde_json::from_value::<cielon_proto::PresencePointer>(val).map_err(
                            |e| RpcError::BadParams(format!("invalid pointer: {e}")),
                        )?,
                    )),
                };
                let typing_draft = match raw_typing_draft {
                    None => None,
                    Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(false)) => Some(None),
                    Some(serde_json::Value::String(s)) => Some(Some(s)),
                    Some(_) => return Err(RpcError::BadParams("invalid typingDraft".into())),
                };
                if p.state == cielon_proto::PresenceState::Left {
                    if let Some(handle) = self.doc_host.get_open(&p.chat_id) {
                        handle.chat2_send_presence_update_full(
                            p.state,
                            viewport,
                            pointer,
                            open_door,
                            typing_draft,
                        );
                    }
                } else {
                    let handle = self
                        .doc_host
                        .open_async(&p.chat_id)
                        .await
                        .map_err(engine_rpc_error)?;
                    handle.chat2_send_presence_update_full(
                        p.state,
                        viewport,
                        pointer,
                        open_door,
                        typing_draft,
                    );
                }
                RpcReply::value(&serde_json::json!({ "ok": true }))
            }
            methods::WATCH_CHAT_COMMENTS => {
                let p: ChatParams = parse_params(params)?;
                let handle = self
                    .doc_host
                    .open_async(&p.chat_id)
                    .await
                    .map_err(engine_rpc_error)?;
                let org_sync = self.org_sync.clone();
                let (initial_head, initial_comments, initial_state, initial_error, initial_synced) =
                    if !org_sync.has_edge() {
                        (
                            0,
                            Vec::new(),
                            cielon_proto::SubscriptionState::Ready,
                            None,
                            true,
                        )
                    } else {
                        match org_sync.fetch_comments(&p.chat_id, 0).await {
                            Ok((head_seq, comments)) => {
                                handle.chat2_merge_reconciled_comments(head_seq, comments.clone());
                                (
                                    head_seq,
                                    comments,
                                    cielon_proto::SubscriptionState::Ready,
                                    None,
                                    true,
                                )
                            }
                            Err(err) => {
                                let (state, msg) = classify_comments_fetch_error(&err);
                                (0, Vec::new(), state, Some(msg), false)
                            }
                        }
                    };
                Ok(RpcReply::Stream(chat_comments_stream(
                    handle,
                    org_sync,
                    initial_head,
                    initial_comments,
                    initial_state,
                    initial_error,
                    initial_synced,
                )))
            }
            methods::POST_CHAT_COMMENT => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    body: String,
                    #[serde(default)]
                    reply_to_message_id: Option<String>,
                    #[serde(default)]
                    mentions: Vec<String>,
                    #[serde(default)]
                    anchor: Option<cielon_proto::CommentAnchor>,
                    #[serde(default)]
                    request_review: bool,
                    #[serde(default)]
                    reviewers: Option<Vec<String>>,
                }
                let p: Params = parse_params(params)?;
                let comment = self
                    .org_sync
                    .post_comment(
                        &p.chat_id,
                        &p.body,
                        p.reply_to_message_id.as_deref(),
                        &p.mentions,
                        p.anchor.as_ref(),
                        p.request_review,
                        p.reviewers.as_deref(),
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host
                    .merge_comment_if_open(&p.chat_id, comment.clone());
                RpcReply::value(&serde_json::json!({ "comment": comment }))
            }
            methods::REQUEST_CHAT_COMMENT_REVIEW => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    comment_id: String,
                    #[serde(default)]
                    reviewers: Option<Vec<String>>,
                }
                let p: Params = parse_params(params)?;
                let res = self
                    .org_sync
                    .request_comment_review(
                        &p.chat_id,
                        &p.comment_id,
                        p.reviewers.as_deref(),
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                RpcReply::value(&res)
            }
            methods::EDIT_CHAT_COMMENT => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    comment_id: String,
                    body: String,
                }
                let p: Params = parse_params(params)?;
                let comment = self
                    .org_sync
                    .edit_comment(&p.chat_id, &p.comment_id, &p.body)
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host
                    .merge_comment_if_open(&p.chat_id, comment.clone());
                RpcReply::value(&serde_json::json!({ "comment": comment }))
            }
            methods::RESOLVE_CHAT_COMMENT => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    comment_id: String,
                    resolved: bool,
                }
                let p: Params = parse_params(params)?;
                let comment = self
                    .org_sync
                    .resolve_comment(&p.chat_id, &p.comment_id, p.resolved)
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host
                    .merge_comment_if_open(&p.chat_id, comment.clone());
                RpcReply::value(&serde_json::json!({ "comment": comment }))
            }
            methods::LINK_CHAT_COMMENT_REVIEW => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    comment_id: String,
                    #[serde(default)]
                    request_message_id: Option<String>,
                    #[serde(default)]
                    result_message_id: Option<String>,
                    #[serde(default)]
                    expected_request_message_id: Option<String>,
                    #[serde(default)]
                    previous_request_message_id: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let prev_req = p.previous_request_message_id.as_deref().map(|s| {
                    if s.is_empty() {
                        None
                    } else {
                        Some(s)
                    }
                });
                let comment = self
                    .org_sync
                    .link_comment_review(
                        &p.chat_id,
                        &p.comment_id,
                        p.request_message_id.as_deref(),
                        p.result_message_id.as_deref(),
                        p.expected_request_message_id.as_deref(),
                        prev_req,
                    )
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host
                    .merge_comment_if_open(&p.chat_id, comment.clone());
                RpcReply::value(&serde_json::json!({ "comment": comment }))
            }
            methods::DELETE_CHAT_COMMENT => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    comment_id: String,
                }
                let p: Params = parse_params(params)?;
                let comment = self
                    .org_sync
                    .delete_comment(&p.chat_id, &p.comment_id)
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host
                    .merge_comment_if_open(&p.chat_id, comment.clone());
                RpcReply::value(&serde_json::json!({ "comment": comment }))
            }
            methods::WATCH_CHAT_REACTIONS => {
                let p: ChatParams = parse_params(params)?;
                let handle = self
                    .doc_host
                    .open_async(&p.chat_id)
                    .await
                    .map_err(engine_rpc_error)?;
                let org_sync = self.org_sync.clone();
                let (initial_head, initial_reactions, initial_state, initial_error, initial_synced) =
                    if !org_sync.has_edge() {
                        (
                            0,
                            Vec::new(),
                            cielon_proto::SubscriptionState::Ready,
                            None,
                            true,
                        )
                    } else {
                        match org_sync.fetch_reactions(&p.chat_id, 0).await {
                            Ok((head_seq, reactions)) => {
                                handle.chat2_merge_reconciled_reactions(head_seq, reactions.clone());
                                (
                                    head_seq,
                                    reactions,
                                    cielon_proto::SubscriptionState::Ready,
                                    None,
                                    true,
                                )
                            }
                            Err(err) => {
                                let (state, msg) = classify_comments_fetch_error(&err);
                                (0, Vec::new(), state, Some(msg), false)
                            }
                        }
                    };
                Ok(RpcReply::Stream(chat_reactions_stream(
                    handle,
                    org_sync,
                    initial_head,
                    initial_reactions,
                    initial_state,
                    initial_error,
                    initial_synced,
                )))
            }
            methods::ADD_CHAT_REACTION => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    message_id: String,
                    emoji: String,
                }
                let p: Params = parse_params(params)?;
                let reaction = self
                    .org_sync
                    .add_reaction(&p.chat_id, &p.message_id, &p.emoji)
                    .await
                    .map_err(engine_rpc_error)?;
                if let Some(ref r) = reaction {
                    self.doc_host.merge_reaction_if_open(&p.chat_id, r.clone());
                }
                RpcReply::value(&serde_json::json!({ "reaction": reaction }))
            }
            methods::REMOVE_CHAT_REACTION => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    message_id: String,
                    emoji: String,
                }
                let p: Params = parse_params(params)?;
                let reaction = self
                    .org_sync
                    .remove_reaction(&p.chat_id, &p.message_id, &p.emoji)
                    .await
                    .map_err(engine_rpc_error)?;
                if let Some(ref r) = reaction {
                    self.doc_host.merge_reaction_if_open(&p.chat_id, r.clone());
                }
                RpcReply::value(&serde_json::json!({ "reaction": reaction }))
            }
            methods::WATCH_CHAT_PROPOSALS => {
                let p: ChatParams = parse_params(params)?;
                let handle = self
                    .doc_host
                    .open_async(&p.chat_id)
                    .await
                    .map_err(engine_rpc_error)?;
                let org_sync = self.org_sync.clone();
                let (
                    initial_head,
                    initial_room_head,
                    initial_proposals,
                    initial_state,
                    initial_error,
                    initial_synced,
                ) = if !org_sync.has_edge() {
                    (
                        0,
                        handle.chat2_room_head_seq(),
                        Vec::new(),
                        cielon_proto::SubscriptionState::Ready,
                        None,
                        true,
                    )
                } else {
                    match org_sync.fetch_proposals(&p.chat_id, 0).await {
                        Ok((head_seq, room_head_seq, proposals)) => {
                            handle.chat2_merge_reconciled_proposals(
                                head_seq,
                                room_head_seq,
                                proposals.clone(),
                            );
                            (
                                head_seq,
                                room_head_seq,
                                proposals,
                                cielon_proto::SubscriptionState::Ready,
                                None,
                                true,
                            )
                        }
                        Err(err) => {
                            let (state, msg) = classify_comments_fetch_error(&err);
                            (0, handle.chat2_room_head_seq(), Vec::new(), state, Some(msg), false)
                        }
                    }
                };
                Ok(RpcReply::Stream(chat_proposals_stream(
                    handle,
                    org_sync,
                    initial_head,
                    initial_room_head,
                    initial_proposals,
                    initial_state,
                    initial_error,
                    initial_synced,
                )))
            }
            methods::LIST_CHAT_PROPOSALS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    #[serde(default)]
                    after_seq: u64,
                }
                let p: Params = parse_params(params)?;
                let (head_seq, current_room_head_seq, proposals) = self
                    .org_sync
                    .fetch_proposals(&p.chat_id, p.after_seq)
                    .await
                    .map_err(engine_rpc_error)?;
                if let Ok(handle) = self.doc_host.open_async(&p.chat_id).await {
                    handle.chat2_merge_reconciled_proposals(
                        head_seq,
                        current_room_head_seq,
                        proposals.clone(),
                    );
                }
                RpcReply::value(&serde_json::json!({
                    "headSeq": head_seq,
                    "currentRoomHeadSeq": current_room_head_seq,
                    "proposals": proposals,
                }))
            }
            methods::CREATE_CHAT_PROPOSAL => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    #[serde(default)]
                    id: Option<String>,
                    #[serde(default)]
                    client_request_id: Option<String>,
                    title: String,
                    rationale: String,
                    #[serde(default)]
                    test_evidence: Option<String>,
                    #[serde(default)]
                    base_message_id: Option<String>,
                    #[serde(default)]
                    base_head_seq: Option<u64>,
                    #[serde(default)]
                    base_branch: Option<String>,
                    changes: Vec<cielon_proto::ProposalChange>,
                }
                let p: Params = parse_params(params)?;
                let mut body = serde_json::json!({
                    "title": p.title,
                    "rationale": p.rationale,
                    "changes": p.changes,
                });
                if let Some(id) = p.id {
                    body["id"] = serde_json::Value::String(id);
                }
                if let Some(client_request_id) = p.client_request_id {
                    body["clientRequestId"] = serde_json::Value::String(client_request_id);
                }
                if let Some(test_evidence) = p.test_evidence {
                    body["testEvidence"] = serde_json::Value::String(test_evidence);
                }
                if let Some(base_message_id) = p.base_message_id {
                    body["baseMessageId"] = serde_json::Value::String(base_message_id);
                }
                if let Some(base_head_seq) = p.base_head_seq {
                    body["baseHeadSeq"] = serde_json::json!(base_head_seq);
                }
                if let Some(base_branch) = p.base_branch {
                    body["baseBranch"] = serde_json::Value::String(base_branch);
                }
                let (proposal, duplicate, current_room_head_seq) = self
                    .org_sync
                    .create_proposal(&p.chat_id, body)
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host.merge_proposal_if_open(
                    &p.chat_id,
                    proposal.clone(),
                    current_room_head_seq,
                );
                RpcReply::value(&serde_json::json!({
                    "proposal": proposal,
                    "duplicate": duplicate,
                    "currentRoomHeadSeq": current_room_head_seq,
                }))
            }
            methods::UPDATE_CHAT_PROPOSAL => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    proposal_id: String,
                    action: String,
                    #[serde(default)]
                    expected_rev_seq: Option<u64>,
                    #[serde(default)]
                    acknowledge_stale: Option<bool>,
                    #[serde(default)]
                    acknowledged_room_head_seq: Option<u64>,
                    #[serde(default)]
                    acknowledged_conflict_files: Option<Vec<String>>,
                    #[serde(default)]
                    acknowledged_conflict_proposal_ids: Option<Vec<String>>,
                    #[serde(default)]
                    decision_note: Option<String>,
                    #[serde(default)]
                    applied_request_message_id: Option<String>,
                    #[serde(default)]
                    applied_result_message_id: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let mut body = serde_json::json!({ "action": p.action });
                if let Some(rev) = p.expected_rev_seq {
                    body["expectedRevSeq"] = serde_json::json!(rev);
                }
                if let Some(ack) = p.acknowledge_stale {
                    body["acknowledgeStale"] = serde_json::Value::Bool(ack);
                }
                if let Some(head) = p.acknowledged_room_head_seq {
                    body["acknowledgedRoomHeadSeq"] = serde_json::json!(head);
                }
                if let Some(files) = p.acknowledged_conflict_files {
                    body["acknowledgedConflictFiles"] = serde_json::json!(files);
                }
                if let Some(pids) = p.acknowledged_conflict_proposal_ids {
                    body["acknowledgedConflictProposalIds"] = serde_json::json!(pids);
                }
                if let Some(note) = p.decision_note {
                    body["decisionNote"] = serde_json::Value::String(note);
                }
                if let Some(req_id) = p.applied_request_message_id {
                    body["appliedRequestMessageId"] = serde_json::Value::String(req_id);
                }
                if let Some(res_id) = p.applied_result_message_id {
                    body["appliedResultMessageId"] = serde_json::Value::String(res_id);
                }
                let (proposal, changed, idempotent, current_room_head_seq) = self
                    .org_sync
                    .update_proposal(&p.chat_id, &p.proposal_id, body)
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host.merge_proposal_if_open(
                    &p.chat_id,
                    proposal.clone(),
                    current_room_head_seq,
                );
                RpcReply::value(&serde_json::json!({
                    "proposal": proposal,
                    "changed": changed,
                    "idempotent": idempotent,
                    "currentRoomHeadSeq": current_room_head_seq,
                }))
            }
            methods::WATCH_CHAT_CONTROL_GRANTS => {
                let p: ChatParams = parse_params(params)?;
                let handle = self
                    .doc_host
                    .open_async(&p.chat_id)
                    .await
                    .map_err(engine_rpc_error)?;
                let org_sync = self.org_sync.clone();
                let share = org_sync.share_for(&p.chat_id);
                let share_supports = share.as_ref().is_some_and(|s| s.supports_control_grants);
                let (
                    initial_head,
                    initial_supports,
                    initial_grants,
                    initial_state,
                    initial_error,
                    initial_synced,
                ) = if !org_sync.has_edge() || share.is_none() {
                    (
                        0,
                        share_supports,
                        Vec::new(),
                        cielon_proto::SubscriptionState::Ready,
                        None,
                        !org_sync.has_edge(),
                    )
                } else {
                    match org_sync.fetch_control_grants(&p.chat_id, 0).await {
                        Ok((head_seq, _active_grant, supports_control_grants, grants)) => {
                            handle.chat2_merge_reconciled_control_grants(
                                head_seq,
                                Some(supports_control_grants),
                                grants.clone(),
                            );
                            (
                                head_seq,
                                supports_control_grants,
                                grants,
                                cielon_proto::SubscriptionState::Ready,
                                None,
                                true,
                            )
                        }
                        Err(err) => {
                            let (state, msg) = classify_comments_fetch_error(&err);
                            (0, share_supports, Vec::new(), state, Some(msg), false)
                        }
                    }
                };
                Ok(RpcReply::Stream(chat_control_grants_stream(
                    handle,
                    org_sync,
                    initial_head,
                    initial_supports,
                    initial_grants,
                    initial_state,
                    initial_error,
                    initial_synced,
                )))
            }
            methods::LIST_CHAT_CONTROL_GRANTS => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    #[serde(default)]
                    after_seq: u64,
                }
                let p: Params = parse_params(params)?;
                let (head_seq, active_grant, supports_control_grants, grants) = self
                    .org_sync
                    .fetch_control_grants(&p.chat_id, p.after_seq)
                    .await
                    .map_err(engine_rpc_error)?;
                if let Ok(handle) = self.doc_host.open_async(&p.chat_id).await {
                    handle.chat2_merge_reconciled_control_grants(
                        head_seq,
                        Some(supports_control_grants),
                        grants.clone(),
                    );
                }
                RpcReply::value(&serde_json::json!({
                    "headSeq": head_seq,
                    "activeGrant": active_grant,
                    "supportsControlGrants": supports_control_grants,
                    "grants": grants,
                }))
            }
            methods::REQUEST_CHAT_CONTROL => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied(
                        "RequestChatControl is not permitted for non-local callers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    scope: String,
                    #[serde(default)]
                    reason: Option<String>,
                    #[serde(default)]
                    client_request_id: Option<String>,
                }
                let p: Params = parse_params(params)?;
                let mut body = serde_json::json!({
                    "scope": p.scope,
                });
                if let Some(reason) = p.reason {
                    body["reason"] = serde_json::Value::String(reason);
                }
                if let Some(req_id) = p.client_request_id {
                    body["clientRequestId"] = serde_json::Value::String(req_id);
                }
                let (grant, idempotent) = self
                    .org_sync
                    .request_chat_control(&p.chat_id, body)
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host
                    .merge_control_grant_if_open(&p.chat_id, grant.clone());
                RpcReply::value(&serde_json::json!({
                    "grant": grant,
                    "idempotent": idempotent,
                }))
            }
            methods::UPDATE_CHAT_CONTROL_GRANT => {
                if !cielon_rpc::caller().is_local() {
                    return Err(RpcError::PermissionDenied(
                        "UpdateChatControlGrant is not permitted for non-local callers".into(),
                    ));
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Params {
                    chat_id: String,
                    grant_id: String,
                    action: String,
                    #[serde(default)]
                    expected_rev_seq: Option<u64>,
                    #[serde(default)]
                    decision_note: Option<String>,
                    #[serde(default)]
                    confirm_local_driver: Option<bool>,
                }
                let p: Params = parse_params(params)?;
                let mut body = serde_json::json!({ "action": p.action });
                if let Some(rev) = p.expected_rev_seq {
                    body["expectedRevSeq"] = serde_json::json!(rev);
                }
                if let Some(note) = p.decision_note {
                    body["decisionNote"] = serde_json::Value::String(note);
                }
                if let Some(confirm) = p.confirm_local_driver {
                    body["confirmLocalDriver"] = serde_json::Value::Bool(confirm);
                }
                let (grant, changed, idempotent) = self
                    .org_sync
                    .update_chat_control_grant(&p.chat_id, &p.grant_id, body)
                    .await
                    .map_err(engine_rpc_error)?;
                self.doc_host
                    .merge_control_grant_if_open(&p.chat_id, grant.clone());
                RpcReply::value(&serde_json::json!({
                    "grant": grant,
                    "changed": changed,
                    "idempotent": idempotent,
                }))
            }
            other => Err(RpcError::UnknownMethod(other.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_chat_starts_early_only_for_an_agent_not_known_signed_out() {
        use cielon_proto::HarnessId;
        let snapshot = |accounts: serde_json::Value| -> cielon_proto::AgentAccountsSnapshot {
            serde_json::from_value(serde_json::json!({ "accounts": accounts, "warnings": [] }))
                .unwrap()
        };
        let none = |_: &str| false;
        let signed_out = snapshot(serde_json::json!([]));
        let claude_in =
            snapshot(serde_json::json!([{ "id": "a", "harness": "claude-code", "active": true }]));
        let claude_saved =
            snapshot(serde_json::json!([{ "id": "a", "harness": "claude-code", "active": false }]));
        assert!(warm_signed_out(Some(&signed_out), HarnessId::ClaudeCode, none));
        assert!(warm_signed_out(Some(&signed_out), HarnessId::Codex, none));
        assert!(warm_signed_out(Some(&claude_saved), HarnessId::ClaudeCode, none));
        assert!(!warm_signed_out(Some(&claude_in), HarnessId::ClaudeCode, none));
        assert!(!warm_signed_out(Some(&signed_out), HarnessId::ClaudeCode, |n| n
            == "ANTHROPIC_API_KEY"));
        assert!(!warm_signed_out(Some(&signed_out), HarnessId::Codex, |n| n == "OPENAI_API_KEY"));
        assert!(!warm_signed_out(None, HarnessId::ClaudeCode, none));
        assert!(!warm_signed_out(Some(&signed_out), HarnessId::Opencode, none));
    }

    fn apply_frame(list: &[serde_json::Value], frame: &serde_json::Value, key: &str) -> Vec<serde_json::Value> {
        if let Some(whole) = frame.as_array() {
            return whole.clone();
        }
        let id = |row: &serde_json::Value| row[key].as_str().unwrap_or_default().to_owned();
        let removed: Vec<&str> = frame["removed"].as_array().unwrap().iter().filter_map(|k| k.as_str()).collect();
        let mut rows: Vec<serde_json::Value> = list.iter().filter(|row| !removed.contains(&id(row).as_str())).cloned().collect();
        for row in frame["changed"].as_array().unwrap() {
            match rows.iter_mut().find(|r| id(r) == id(row)) {
                Some(slot) => *slot = row.clone(),
                None => rows.push(row.clone()),
            }
        }
        if let Some(order) = frame["order"].as_array() {
            rows = order.iter().filter_map(|k| rows.iter().find(|r| id(r) == k.as_str().unwrap()).cloned()).collect();
        }
        rows
    }

    #[test]
    fn a_keyed_watch_sends_only_the_rows_that_changed() {
        use serde_json::json;
        let lists = [
            json!([{ "id": "a", "seen": 1 }, { "id": "b", "seen": 1 }, { "id": "c", "seen": 1 }]),
            json!([{ "id": "a", "seen": 1 }, { "id": "b", "seen": 2 }, { "id": "c", "seen": 1 }]),
            json!([{ "id": "a", "seen": 1 }, { "id": "b", "seen": 2 }, { "id": "c", "seen": 1 }]),
            json!([{ "id": "c", "seen": 1 }, { "id": "a", "seen": 1 }, { "id": "d", "seen": 0 }]),
            json!([]),
        ];
        let mut sent = None;
        let mut shown: Vec<serde_json::Value> = Vec::new();
        let mut frames = Vec::new();
        for list in &lists {
            let rows = list.as_array().unwrap().clone();
            let (frame, now) = keyed_frame(rows, "id", sent.take());
            sent = Some(now);
            if let Some(frame) = &frame {
                shown = apply_frame(&shown, frame, "id");
            }
            assert_eq!(&serde_json::Value::Array(shown.clone()), list);
            frames.push(frame);
        }
        assert!(frames[0].as_ref().unwrap().is_array(), "the whole list first");
        assert_eq!(frames[1], Some(json!({ "changed": [{ "id": "b", "seen": 2 }], "removed": [] })));
        assert_eq!(frames[2], None, "nothing changed: nothing sent");
        assert_eq!(
            frames[3],
            Some(json!({ "changed": [{ "id": "d", "seen": 0 }], "removed": ["b"], "order": ["c", "a", "d"] }))
        );
        assert_eq!(frames[4], Some(json!({ "changed": [], "removed": ["c", "a", "d"] })));
    }

    #[test]
    fn changes_are_opt_in() {
        assert!(!wants_changes(&serde_json::json!({})));
        assert!(!wants_changes(&serde_json::Value::Null));
        assert!(wants_changes(&serde_json::json!({ "changes": true })));
    }

    #[tokio::test]
    async fn voice_owner_is_shared_across_services_and_shutdown_retires_it() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let first = core.rpc_service();
        let second = core.rpc_service();
        let lease = first.voice.reserve("chat").unwrap();
        assert!(second.voice.owns_chat("chat"));
        assert_eq!(
            second.voice.reserve("other").unwrap_err(),
            cielon_proto::voice::VoiceRejection::Busy
        );
        let owner = second.voice.own(lease).unwrap();
        core.sessions.shutdown().await;
        assert!(!first.voice.owns_chat("chat"));
        drop(owner);
    }

    #[tokio::test]
    async fn chats_created_by_a_voice_orchestrator_are_top_level() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let orchestrator = format!("{}1", cielon_proto::voice::ORCHESTRATOR_CHAT_PREFIX);
        for (chat, parent, expected) in [
            ("worker", orchestrator.as_str(), None),
            ("side", "ordinary", Some("ordinary")),
        ] {
            rpc.handle(
                methods::MUTATE,
                serde_json::json!({"op":"createChat", "chatId":chat,
                    "parentChatId":parent, "deviceId":core.device_id,
                    "config":{"harness":"codex","sandbox":"workspace-write"}}),
            )
            .await
            .unwrap();
            let row = core.workspace.chat(chat).unwrap().unwrap();
            assert_eq!(row.parent_chat_id.as_deref(), expected);
        }
        core.sessions.shutdown().await;
    }

    #[tokio::test]
    async fn a_child_s_kind_is_recorded_only_with_a_parent() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        use cielon_proto::ChildKind;
        for (chat, parent, kind, expected) in [
            ("sub", Some("main"), Some("subagent"), Some(ChildKind::Subagent)),
            ("side", Some("main"), Some("side"), Some(ChildKind::Side)),
            ("plain-side", Some("main"), None, None),
            ("future", Some("main"), Some("orbit"), None),
            ("top", None, Some("subagent"), None),
        ] {
            let mut params = serde_json::json!({"op":"createChat", "chatId":chat,
                "deviceId":core.device_id,
                "config":{"harness":"codex","sandbox":"workspace-write"}});
            if let Some(parent) = parent {
                params["parentChatId"] = parent.into();
            }
            if let Some(kind) = kind {
                params["childKind"] = kind.into();
            }
            rpc.handle(methods::MUTATE, params).await.unwrap();
            let row = core.workspace.chat(chat).unwrap().unwrap();
            assert_eq!(row.child_kind, expected, "{chat}");
        }
        core.sessions.shutdown().await;
    }

    #[tokio::test]
    async fn voice_origin_uses_normal_remote_routing() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(HarnessRegistry::new()),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let lease = rpc.voice.reserve("voice-origin").unwrap();
        let owner = rpc.voice.own(lease).unwrap();
        for method in [methods::QUEUE_COMMAND, methods::QUEUE_MESSAGE] {
            let error = match rpc.handle(method, serde_json::json!({"originChatId":"voice-origin","targetDeviceId":"remote","chatId":"other"})).await {
                Err(error) => error,
                Ok(_) => panic!("offline remote routing unexpectedly succeeded"),
            };
            assert!(
                matches!(error, RpcError::Failed(ref message) if message == "cannot reach device remote: remote routing unavailable (offline)")
            );
        }
        rpc.handle(
            methods::MUTATE,
            serde_json::json!({"op":"createChat", "chatId":"remote-grok",
                "originChatId":"voice-origin", "deviceId":"remote",
                "config":{"harness":"grok","sandbox":"workspace-write"}}),
        )
        .await
        .unwrap();
        let chat = core.workspace.chat("remote-grok").unwrap().unwrap();
        assert_eq!(chat.device_id, "remote");
        assert_eq!(chat.config.unwrap().harness, HarnessId::Grok);
        drop(owner);
        core.sessions.shutdown().await;
    }

    #[cfg(unix)]
    async fn installer_rpc_fixture(mode: &str) {
        use std::{os::unix::fs::PermissionsExt, sync::Arc};
        if std::env::var_os("ZERON_INSTALL_FIXTURE_CHILD").is_none() {
            let root = tempfile::tempdir().unwrap();
            let bin = root.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let script = match mode {
                "success" => {
                    "test -z \"$ZERON_INSTALL_FIXTURE_CHILD\" && test -z \"$CLAUDECODE\" && printf '#!/bin/sh\\necho 99.0.0\\n' > \"$CODEX_EXECUTABLE\" && /bin/chmod +x \"$CODEX_EXECUTABLE\""
                }
                "failure" => "echo 'fixture failure api_key=private' >&2; exit 7",
                "missing" => "exit 0",
                "cancel" => "echo ready > \"$READY_FILE\"; sleep 60",
                "npm" => "npm install -g @openai/codex",
                _ => unreachable!(),
            };
            let test = format!("rpc::tests::installer_rpc_{mode}");
            let output = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test, "--nocapture", "--include-ignored"])
                .env("ZERON_INSTALL_FIXTURE_CHILD", root.path())
                .env("ZERON_INSTALLER_COMMAND_CODEX", script)
                .env("ZERON_NO_LOGIN_SHELL", "1")
                .env("HOME", root.path())
                .env("XDG_CONFIG_HOME", root.path().join("config"))
                .env("CODEX_EXECUTABLE", bin.join("codex"))
                .env("CLAUDECODE", "nested-test")
                .env("READY_FILE", root.path().join("ready"))
                .env("npm_config_prefix", root.path())
                .env("npm_config_cache", root.path().join("npm-cache"))
                .env(
                    "PATH",
                    std::env::join_paths(
                        std::iter::once(bin)
                            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
                    )
                    .unwrap(),
                )
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            println!("{}", String::from_utf8_lossy(&output.stdout));
            return;
        }
        let root =
            std::path::PathBuf::from(std::env::var_os("ZERON_INSTALL_FIXTURE_CHILD").unwrap());
        let registry = Arc::new(HarnessRegistry::new());
        registry.register(Arc::new(cielon_harness::CodexHarness::new()));
        let core = crate::EngineCore::assemble(
            &root.join("engine"),
            registry.clone(),
            HarnessId::Codex,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let params = serde_json::json!({"harness": "codex"});
        assert!(!registry.descriptors()[0].installed);
        assert_eq!(registry.descriptors()[0].enabled, Some(false));
        let result = if mode == "cancel" {
            let rpc = rpc.clone();
            let task = tokio::spawn(async move {
                rpc.handle(
                    methods::INSTALL_HARNESS,
                    serde_json::json!({"harness": "codex"}),
                )
                .await
            });
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !root.join("ready").exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let other = core.rpc_service();
            assert!(
                matches!(other.handle(methods::INSTALL_HARNESS, params.clone()).await, Err(RpcError::Failed(e)) if e == "already installing")
            );
            other.handle(methods::CANCEL_INSTALL, params).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap()
        } else {
            rpc.handle(methods::INSTALL_HARNESS, params).await
        };
        match mode {
            "success" | "npm" => {
                let RpcReply::Value(value) = result.unwrap() else {
                    panic!("expected descriptors");
                };
                let list: Vec<crate::registry::HarnessDescriptor> =
                    serde_json::from_value(value).unwrap();
                assert!(list[0].installed);
                assert_eq!(list[0].enabled, Some(true));
                assert!(list[0].can_install);
                let path = root.join("bin/codex");
                assert!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o111 != 0);
                println!(
                    "InstallHarness ({mode}): installed=false/enabled=false -> installed=true/enabled=true; {}",
                    path.display()
                );
            }
            "failure" => assert!(
                matches!(result, Err(RpcError::Failed(e)) if e.contains("fixture failure") && e.contains("[REDACTED]") && !e.contains("private"))
            ),
            "missing" => assert!(
                matches!(result, Err(RpcError::Failed(e)) if e.contains("installer finished but `codex` was not found on PATH"))
            ),
            "cancel" => {
                assert!(matches!(result, Err(RpcError::Failed(e)) if e.contains("cancelled")));
                assert!(registry.installs.begin(HarnessId::Codex).is_ok());
            }
            _ => unreachable!(),
        }
        assert!(forwardable(methods::CANCEL_INSTALL));
        core.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_success() {
        installer_rpc_fixture("success").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_failure() {
        installer_rpc_fixture("failure").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_missing() {
        installer_rpc_fixture("missing").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn installer_rpc_cancel() {
        installer_rpc_fixture("cancel").await;
    }
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "downloads the official npm package into an isolated temporary prefix"]
    async fn installer_rpc_npm() {
        installer_rpc_fixture("npm").await;
    }

    #[tokio::test]
    async fn explicit_install_rpc_verifies_archive_and_refreshes_descriptors() {
        use sha2::{Digest, Sha512};
        use std::io::Write;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use cielon_harness::archive_install::{ArchivePin, ensure_installed, installed_entry};
        if std::env::var_os("ZERON_INSTALL_RPC_TEST").is_none() {
            let root = tempfile::tempdir().unwrap();
            let output = tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "rpc::tests::explicit_install_rpc_verifies_archive_and_refreshes_descriptors",
                    "--nocapture",
                ])
                .env("ZERON_INSTALL_RPC_TEST", "1")
                .env("CIELON_ADAPTERS_DIR", root.path())
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        if !cielon_harness::acp::can_install(HarnessId::Antigravity) {
            return;
        }
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("server", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let digest = Box::leak(format!("{:x}", Sha512::digest(&bytes)).into_boxed_str());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Box::leak(
            format!("http://{}/archive.zip", listener.local_addr().unwrap()).into_boxed_str(),
        );
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            let mut buf = [0; 4096];
            while !headers.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let count = socket.read(&mut buf).await.unwrap();
                assert!(count > 0, "archive request closed before its headers");
                headers.extend_from_slice(&buf[..count]);
            }
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(&bytes).await.unwrap();
        });
        let pin = ArchivePin {
            name: "explicit-install-test",
            version: "1",
            url,
            entry: "server",
            sha512: digest,
        };
        let registry = HarnessRegistry::new();
        let descriptor = serde_json::from_value(serde_json::json!({
            "id": "antigravity", "name": "Antigravity", "supportsSteering": true,
            "steeringMode": "turn-boundary", "reasoningLevels": [], "installed": false
        }))
        .unwrap();
        registry.register_lazy(
            descriptor,
            Box::new(move || installed_entry(&pin).is_some()),
            Box::new(|| panic!("installation must not spawn the harness")),
        );
        assert!(!registry.descriptors()[0].installed);
        let result = install_harness_with(&registry, HarnessId::Antigravity, || async {
            ensure_installed(pin, "Test adapter").await.map(|_| ())
        })
        .await
        .unwrap();
        assert!(result[0].installed);
        assert_eq!(result[0].enabled, Some(true));
        assert!(result[0].can_install);
        assert!(installed_entry(&pin).unwrap().is_file());
        server.await.unwrap();
        install_harness_with(&registry, HarnessId::Antigravity, || async {
            ensure_installed(pin, "Test adapter").await.map(|_| ())
        })
        .await
        .unwrap();
        assert!(
            install_harness_with(&registry, HarnessId::Mock, || async {
                panic!("unsupported harness must not invoke an installer")
            })
            .await
            .is_err()
        );
        assert!(forwardable(methods::INSTALL_HARNESS));
        assert_eq!(
            forward_deadline(methods::INSTALL_HARNESS),
            std::time::Duration::from_secs(15 * 60)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_reader_holding_the_transcript_gets_what_changed_since() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig { device_id: "viewer".into(), default_harness: cielon_proto::HarnessId::Mock, edge: None },
        );
        let handle = host.open("kept").unwrap();
        for i in 0..300 {
            handle.write_user_message(&format!("m{i}"), &format!("words {i}"), i).unwrap();
        }
        let mut whole = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let sent = whole.next().await.unwrap();
        drop(whole);
        let held: Vec<serde_json::Value> = sent["reset"].as_array().unwrap().clone();
        let known: Vec<(String, u64)> = held
            .iter()
            .map(|e| (e["id"].as_str().unwrap().to_owned(), cielon_doc::entry_sum(e)))
            .collect();
        handle.write_user_message("away", "while away", 400).unwrap();
        let mut stream = since_doc_messages_stream(host.clone(), "kept".into(), Default::default(), known)
            .await
            .unwrap();
        let first = stream.next().await.unwrap();
        assert_eq!(first["since"], true);
        assert!(first.get("reset").is_none(), "a delta, not the whole copy");
        let upserts = first["upsert"].as_array().unwrap();
        assert_eq!(upserts.len(), 1);
        assert_eq!(upserts[0]["entry"]["id"], "away");
        assert_eq!(first["count"], 301);
        let ids: Vec<String> = handle.doc().read_entries().unwrap().into_iter().map(|e| e.id).collect();
        assert_eq!(
            first["orderSum"].as_u64(),
            Some(cielon_doc::order_sum(ids.iter().map(String::as_str))),
            "the order the reader must hold its rows in"
        );
        assert!(serde_json::to_string(&first).unwrap().len() < 4_000);
        handle.write_user_message("next", "after", 500).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap().unwrap();
        assert_eq!(next["upsert"][0]["entry"]["id"], "next");
        assert_eq!(next["count"], 302);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn local_opening_tail_arrives_before_full_mirror_and_keeps_all_history() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store,
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("whale").unwrap();
        handle
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: "turn".into(),
                role: cielon_doc::MessageRole::Assistant,
                parts: (0..500)
                    .map(|i| cielon_doc::MessagePart::Text {
                        id: format!("part-{i}"),
                        text: "local text".into(),
                    })
                    .collect(),
                created_at: 0,
                device_id: "host".into(),
                status: None,
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            })
            .unwrap();
        let held = handle.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = std::thread::spawn(move || {
            held.import_transcript(|| {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });
        locked_rx.recv().unwrap();
        let opening = tokio::time::timeout(
            Duration::from_secs(2),
            opening_doc_messages_stream(host.clone(), "whale".into(), Default::default()),
        )
        .await;
        release_tx.send(()).unwrap();
        blocker.join().unwrap();
        let mut stream = opening
            .expect("first paint must not wait for publication")
            .unwrap();
        let preview = stream.next().await.unwrap();
        assert_eq!(preview["historyPending"], true);
        assert_eq!(preview["reset"][0]["parts"].as_array().unwrap().len(), 128);
        assert_eq!(preview["reset"][0]["parts"][0]["id"], "part-372");
        handle
            .write_user_message("arrived", "new local message", 1)
            .unwrap();
        let full = stream.next().await.unwrap();
        assert!(full.get("historyPending").is_none());
        assert_eq!(full["reset"][0]["parts"].as_array().unwrap().len(), 500);
        assert_eq!(full["reset"][1]["id"], "arrived");
        handle
            .write_user_message("live", "after attach", 2)
            .unwrap();
        let live = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap();
        let mut entries = Vec::new();
        for value in [full, live] {
            let update: cielon_doc::TranscriptUpdate = serde_json::from_value(value).unwrap();
            cielon_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        }
        assert_eq!(entries.len(), 3);
        assert_eq!(entries.last().unwrap().id, "live");
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn antigravity_disable_does_not_launch_the_server() {
        let registry = HarnessRegistry::new();
        let executable = std::env::current_exe().unwrap();
        registry.register(std::sync::Arc::new(
            cielon_harness::AcpHarness::grok().with_executable(executable.clone()),
        ));
        registry.register(std::sync::Arc::new(
            cielon_harness::AcpHarness::antigravity().with_executable(executable),
        ));
        registry.set_enabled(HarnessId::Antigravity, true).unwrap();

        update_harness_enabled(&registry, HarnessId::Antigravity, false)
            .await
            .unwrap();
        assert!(!registry.enabled_set().contains(&HarnessId::Antigravity));
    }

    #[test]
    fn list_models_force_is_optional_and_backward_compatible() {
        let old: ListModelsParams =
            serde_json::from_value(serde_json::json!({"harness":"codex"})).unwrap();
        assert!(!old.force);
        let forced: ListModelsParams =
            serde_json::from_value(serde_json::json!({"harness":"codex","force":true})).unwrap();
        assert!(forced.force);
    }

    #[tokio::test]
    async fn list_models_retries_once_when_context_changes_mid_probe() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        struct FlippingHarness {
            context_id: AtomicUsize,
            calls: AtomicUsize,
        }
        #[async_trait::async_trait]
        impl cielon_harness::Harness for FlippingHarness {
            fn id(&self) -> HarnessId {
                HarnessId::ClaudeCode
            }
            fn display_name(&self) -> &str {
                "Claude Code"
            }
            fn supports_steering(&self) -> bool {
                false
            }
            fn steering_mode(&self) -> cielon_proto::SteeringMode {
                cielon_proto::SteeringMode::TurnBoundary
            }
            fn reasoning_levels(&self) -> &[cielon_proto::ReasoningLevel] {
                &[]
            }
            fn model_context(
                &self,
            ) -> Result<Option<cielon_harness::ModelContext>, cielon_harness::HarnessError> {
                Ok(Some(cielon_harness::ModelContext {
                    hash: format!("ctx-{}", self.context_id.load(SeqCst)),
                    sample_fingerprint: None,
                    binary_path: "claude".into(),
                    binary_version: Some("2.1.322".into()),
                    cacheable: true,
                }))
            }
            async fn models(&self) -> Result<Vec<cielon_proto::Model>, cielon_harness::HarnessError> {
                Ok(vec![])
            }
            async fn model_catalog(
                &self,
                _force: bool,
            ) -> Result<cielon_harness::ModelCatalog, cielon_harness::HarnessError> {
                let attempt = self.calls.fetch_add(1, SeqCst);
                if attempt == 0 {
                    self.context_id.store(2, SeqCst);
                }
                Ok(cielon_harness::ModelCatalog {
                    models: vec![cielon_proto::Model {
                        default: true,
                        id: format!("claude-attempt-{attempt}"),
                        label: "Claude".into(),
                        provider: None,
                        description: None,
                        reasoning_levels: vec![],
                        options: vec![],
                    }],
                    source: "live",
                })
            }
            async fn run(
                &self,
                _: cielon_proto::RunRequest,
                _: cielon_harness::RunControls,
            ) -> Result<
                futures::stream::BoxStream<
                    'static,
                    Result<cielon_proto::AgentEvent, cielon_harness::HarnessError>,
                >,
                cielon_harness::HarnessError,
            > {
                unreachable!()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let harness = std::sync::Arc::new(FlippingHarness {
            context_id: AtomicUsize::new(1),
            calls: AtomicUsize::new(0),
        });
        let models = list_models_retrying_context_change(dir.path(), harness.clone(), true, None)
            .await
            .unwrap();
        assert_eq!(harness.calls.load(SeqCst), 2);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "claude-attempt-1");
    }

    #[test]
    fn agent_account_params_accept_ui_shape() {
        let p: AgentAccountParams = parse_params(serde_json::json!({
            "id": "acct-1",
            "accountId": "acct-1",
            "harness": "claude-code",
            "targetDeviceId": "dev-2",
        }))
        .expect("ui param shape");
        assert_eq!(p.account_id, "acct-1");
        assert_eq!(p.harness, HarnessId::ClaudeCode);
    }

    #[test]
    fn sidebar_preferences_mutation_accepts_desktop_wire_shape() {
        let p: MutateParams = parse_params(serde_json::json!({
            "op": "changeSidebarPin",
            "change": {"action":"move","sessionId":"chat-b","before":"chat-a","after":null},
        }))
        .expect("sidebar preferences params");
        assert!(matches!(
            p,
            MutateParams::ChangeSidebarPin { change: cielon_proto::SidebarPinChange::Move { session_id, before, .. } }
                if session_id == "chat-b" && before.as_deref() == Some("chat-a")
        ));
    }

    #[test]
    fn local_device_is_not_forwardable() {
        assert!(!forwardable(methods::LOCAL_DEVICE));
        assert!(!forwardable(methods::FOCUS_CHAT));
        assert!(!forwardable(methods::ENGINE_INFO));
        assert!(!forwardable(methods::ENGINE_READY));
        assert!(!forwardable(methods::ACCESS_TOKEN));
        assert!(forwardable(methods::ADD_AGENT_API_KEY));
        assert!(!cielon_rpc::local_only(methods::ADD_AGENT_API_KEY));
        assert!(!cielon_rpc::peer_refused(methods::ADD_AGENT_API_KEY, &serde_json::json!({})));
        assert!(!cielon_rpc::agent_allowed(methods::ADD_AGENT_API_KEY));
        assert!(forwardable(methods::START_AGENT_LOGIN));
        assert!(forwardable(methods::ACTIVATE_AGENT_ACCOUNT));
        assert!(forwardable(methods::RENAME_AGENT_ACCOUNT));
        assert!(!cielon_rpc::local_only(methods::RENAME_AGENT_ACCOUNT));
        assert!(forwardable(methods::QUEUE_COMMAND));
        assert!(forwardable(methods::SEARCH_FILES));
        assert!(forwardable(methods::SEARCH_GIT_HISTORY));
        assert!(forwardable(methods::FETCH_ALL));
        assert!(forwardable(methods::RESOLVE_GIT_AVATARS));
        assert!(forwardable(methods::WATCH_CHECKOUT_CHANGE_REQUEST));
        assert!(is_stream_method(methods::WATCH_CHECKOUT_CHANGE_REQUEST));
        assert!(forwardable(methods::DISCARD_WORKING_TREE));
        assert!(forwardable(methods::LIST_WORKSPACE_DIRECTORY));
        assert!(forwardable(methods::SEARCH_WORKSPACE_FILES));
        assert!(forwardable(methods::READ_WORKSPACE_FILE));
        assert!(forwardable(methods::READ_WORKSPACE_IMAGE));
        assert!(forwardable(methods::DELETE_WORKSPACE_ENTRY));
        assert!(forwardable(methods::MOVE_WORKSPACE_ENTRY));
        assert!(forwardable(methods::CREATE_WORKSPACE_ENTRY));
        assert!(forwardable(methods::TERMINAL_STATUS));
        assert!(forwardable(methods::WRITE_WORKSPACE_FILE));
        assert!(forwardable(methods::WATCH_WORKSPACE_FILES));
        assert!(forwardable(methods::WATCH_WORKSPACE_GIT_STATUS));
        assert!(!is_stream_method(methods::LIST_WORKSPACE_DIRECTORY));
        assert!(!is_stream_method(methods::SEARCH_WORKSPACE_FILES));
        assert!(forwardable(methods::WARM_WORKSPACE_SEARCH));
        assert!(!is_stream_method(methods::WARM_WORKSPACE_SEARCH));
        assert!(forwardable(methods::SEARCH_WORKSPACE_CONTENT));
        assert!(!is_stream_method(methods::SEARCH_WORKSPACE_CONTENT));
        assert!(forwardable(methods::SEARCH_HOME_FOLDERS));
        assert!(forwardable(methods::RELEASE_HOME_FOLDER_SEARCH));
        assert!(!is_stream_method(methods::READ_WORKSPACE_FILE));
        assert!(!is_stream_method(methods::WRITE_WORKSPACE_FILE));
        assert!(is_stream_method(methods::WATCH_WORKSPACE_FILES));
        assert!(is_stream_method(methods::WATCH_WORKSPACE_GIT_STATUS));
        assert!(forwardable(methods::WATCH_HARNESS_UPDATES));
        assert!(is_stream_method(methods::WATCH_HARNESS_UPDATES));
        assert!(forwardable(methods::CHECK_HARNESS_UPDATES));
        assert!(forwardable(methods::APPLY_HARNESS_UPDATE));
        assert!(forwardable(methods::LIST_CHANGE_REQUEST_PAGE));
        assert!(!is_stream_method(methods::LIST_CHANGE_REQUEST_PAGE));
        assert!(forwardable(methods::GET_CHANGE_REQUEST_REPOSITORY));
        assert!(forwardable(methods::GET_CHANGE_REQUEST));
        assert!(forwardable(methods::GET_CHANGE_REQUEST_DIFF));
        assert!(forwardable(methods::POST_CHANGE_REQUEST_COMMENT));
        for method in [
            methods::POST_CHANGE_REQUEST_REVIEW_COMMENT,
            methods::REPLY_CHANGE_REQUEST_THREAD,
            methods::RESOLVE_CHANGE_REQUEST_THREAD,
        ] {
            assert!(forwardable(method) && !is_stream_method(method), "{method}");
        }
        assert!(!is_stream_method(methods::POST_CHANGE_REQUEST_COMMENT));
        assert!(!is_stream_method(methods::GET_CHANGE_REQUEST));
        assert!(!is_stream_method(methods::GET_CHANGE_REQUEST_DIFF));
    }

    #[test]
    fn forward_deadlines_are_tiered_and_bounded() {
        assert!(
            forward_deadline(methods::ADD_AGENT_API_KEY)
                >= crate::agent_accounts::HERMES_KEY_TIMEOUT + std::time::Duration::from_secs(30),
            "a remote Hermes key has time to save and list"
        );
        for method in [methods::LIST_MODELS, methods::LIST_COMMANDS] {
            assert_eq!(
                forward_deadline(method),
                std::time::Duration::from_secs(100)
            );
        }
        use std::time::Duration;
        assert_eq!(
            forward_deadline(methods::CREATE_WORKTREE),
            Duration::from_secs(120)
        );
        assert_eq!(
            forward_deadline(methods::CLONE_REPO),
            Duration::from_secs(15 * 60)
        );
        assert!(
            forward_deadline(methods::APPLY_HARNESS_UPDATE)
                > crate::harness_updates::UPDATE_TIMEOUT
        );
        assert_eq!(
            forward_deadline(methods::CHECK_HARNESS_UPDATES),
            Duration::from_secs(4 * 60)
        );
        assert_eq!(
            forward_deadline(methods::LIST_BRANCHES),
            Duration::from_secs(30)
        );
        assert_eq!(
            forward_deadline(methods::QUEUE_COMMAND),
            Duration::from_secs(30)
        );
        assert_eq!(
            forward_deadline(methods::LIST_CHANGE_REQUEST_PAGE),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn pull_request_errors_are_stable_and_sanitized() {
        for (error, expected) in [
            (
                ChangeRequestError::CliUnavailable,
                capability_errors::PULL_REQUESTS_CLI_UNAVAILABLE,
            ),
            (
                ChangeRequestError::Authentication,
                capability_errors::PULL_REQUESTS_AUTHENTICATION,
            ),
            (
                ChangeRequestError::RateLimited,
                capability_errors::PULL_REQUESTS_RATE_LIMITED,
            ),
            (
                ChangeRequestError::Timeout,
                capability_errors::PULL_REQUESTS_TIMEOUT,
            ),
            (
                ChangeRequestError::Decode,
                capability_errors::PULL_REQUESTS_DECODE,
            ),
            (
                ChangeRequestError::CommandFailed,
                capability_errors::PULL_REQUESTS_COMMAND_FAILED,
            ),
        ] {
            assert!(matches!(
                change_request_rpc_error(error),
                RpcError::Capability(code) if code == expected
            ));
        }
    }

    #[test]
    fn chat_image_folders_fail_closed() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("code").join("app");
        let data = home.path().join(".zeron");
        let scratch_root = data.join("scratch");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(scratch_root.join("2026-10-25-a1b2c3d4")).unwrap();
        let data_dirs = [
            data.clone(),
            data.join("orgs").join("o").join("u").join("uploads"),
            scratch_root.clone(),
        ];
        let folder =
            |cwd: Option<&str>| chat_image_folder(cwd, &scratch_root, home.path(), &data_dirs);
        assert_eq!(
            folder(Some(&project.to_string_lossy())),
            Ok(project.clone())
        );
        assert_eq!(
            folder(Some("~/.zeron/scratch/2026-10-25-a1b2c3d4")),
            Ok(scratch_root.join("2026-10-25-a1b2c3d4"))
        );
        let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let missing = text(&home.path().join("gone"));
        let home_text = text(home.path());
        let above_home = text(home.path().parent().unwrap());
        let root = text(home.path().ancestors().last().unwrap());
        let data_text = text(&data);
        let scratch_text = text(&scratch_root);
        for (cwd, why) in [
            (None, "no working folder of its own"),
            (Some("~"), "no working folder of its own"),
            (Some(""), "no working folder of its own"),
            (Some("relative/app"), "not an absolute path"),
            (Some(missing.as_str()), "doesn't exist"),
            (
                Some("~/.zeron/scratch/2026-10-25-zzzz9999"),
                "doesn't exist",
            ),
            (Some(home_text.as_str()), "home folder, above it"),
            (Some(above_home.as_str()), "home folder, above it"),
            (Some(root.as_str()), "home folder, above it"),
            (Some(data_text.as_str()), "around Cielon's data"),
            (Some(scratch_text.as_str()), "around Cielon's data"),
            (Some("~/.zeron/scratch/."), "around Cielon's data"),
            (Some("~/.zeron/scratch/.."), "around Cielon's data"),
        ] {
            let error = folder(cwd).expect_err(&format!("{cwd:?}"));
            assert!(error.contains(why), "{cwd:?}: {error}");
        }
        assert!(!scratch_root.join("2026-10-25-zzzz9999").exists());
    }

    #[test]
    fn open_terminal_cwd_prefers_explicit_then_chat_then_space_then_home() {
        let home = crate::repos::session_home_dir()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("/proj".into()),
                Some("/chat".into()),
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/proj"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                None,
                Some("/chat".into()),
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/chat"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("~".into()),
                None,
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/space",
            "tilde is a fallback, not an override of the selected project"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                None,
                None,
                Some("/space".into()),
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/space"
        );
        assert_eq!(
            resolve_open_terminal_cwd(None, None, None, std::path::Path::new("/scratch")).unwrap(),
            home
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("~".into()),
                Some("/chat".into()),
                None,
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/chat"
        );
        assert_eq!(
            resolve_open_terminal_cwd(
                Some("  ".into()),
                Some("/chat".into()),
                None,
                std::path::Path::new("/scratch")
            )
            .unwrap(),
            "/chat"
        );
        assert_eq!(canvas_space_id("space-canvas:s1"), Some("s1"));
        assert_eq!(canvas_space_id("space-canvas:"), None);
        assert_eq!(canvas_space_id("chat-1"), None);
    }

    #[test]
    fn tool_file_paths_keep_workspace_activity_only() {
        assert_eq!(
            tool_file_path(&ToolCall::EditFile {
                path: "src/main.rs".into(),
                old_string: None,
                new_string: None,
            }),
            Some("src/main.rs")
        );
        assert_eq!(
            tool_file_path(&ToolCall::Exec {
                command: "cargo test".into(),
            }),
            None
        );
    }
}

#[cfg(test)]
mod context_usage_tests {
    use super::*;
    use futures::StreamExt;
    use std::sync::Arc;

    #[tokio::test]
    async fn replay_cutoff_travels_with_coalesced_backfill_and_live_content() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use cielon_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("replay-chat").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "replay-chat")
            .with_handle(Arc::downgrade(&handle));
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let first: cielon_doc::TranscriptUpdate =
            serde_json::from_value(stream.next().await.unwrap()).unwrap();
        assert!(first.replay_baseline.unwrap().entries.is_empty());

        let source = cielon_doc::SessionDoc::init("replay-chat").unwrap();
        let append = |id: &str| {
            source
                .push_message(&cielon_doc::SessionMessageEntry {
                    id: id.into(),
                    role: cielon_doc::MessageRole::Assistant,
                    parts: vec![cielon_doc::MessagePart::Text {
                        id: "text".into(),
                        text: id.into(),
                    }],
                    created_at: 0,
                    device_id: "writer".into(),
                    status: Some(cielon_doc::MessageStatus::Streaming),
                    continuation_of: None,
                    duration_ms: None,
                    author_user_id: None,
                    author_name: None,
                    human_only: false,
                })
                .unwrap()
        };
        append("cached");
        sink.apply_checkpoint(&source.export_snapshot().unwrap(), 0)
            .unwrap();
        let checkpoint: cielon_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            checkpoint
                .replay_baseline
                .unwrap()
                .entries
                .contains_key("cached")
        );

        let version = source.doc().oplog_vv();
        append("away");
        sink.apply_replay_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            1,
        );
        let version = source.doc().oplog_vv();
        append("live");
        sink.apply_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            2,
        );
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        let cutoff = update.replay_baseline.unwrap();
        assert!(cutoff.entries.contains_key("away"));
        assert!(!cutoff.entries.contains_key("live"));
        let mut entries = vec![];
        cielon_doc::apply_transcript_frame(&mut entries, checkpoint.frame).unwrap();
        cielon_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        assert_eq!(entries.len(), 3);

        let version = source.doc().oplog_vv();
        append("next-live");
        sink.apply_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            3,
        );
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            update.replay_baseline.is_none(),
            "live updates must not resend the history watermark"
        );
        let mut reopened = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let opening: cielon_doc::TranscriptUpdate =
            serde_json::from_value(reopened.next().await.unwrap()).unwrap();
        assert_eq!(
            opening.replay_baseline.unwrap().entries.len(),
            4,
            "reopening includes all existing content as history"
        );
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn replay_metadata_and_backfill_leave_interleaved_local_content_live() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use cielon_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "host".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("interleaved").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "interleaved")
            .with_handle(Arc::downgrade(&handle));
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        stream.next().await.unwrap();
        let source = cielon_doc::SessionDoc::init("interleaved").unwrap();
        sink.apply_checkpoint(&source.export_snapshot().unwrap(), 0)
            .unwrap();
        let entry = |id: &str| cielon_doc::SessionMessageEntry {
            id: id.into(),
            role: cielon_doc::MessageRole::Assistant,
            parts: vec![cielon_doc::MessagePart::Text {
                id: "text".into(),
                text: id.into(),
            }],
            created_at: 0,
            device_id: "host".into(),
            status: Some(cielon_doc::MessageStatus::Streaming),
            continuation_of: None,
            duration_ms: None,
            author_user_id: None,
            author_name: None,
            human_only: false,
        };
        handle.doc().push_message(&entry("local-before")).unwrap();
        source.update_context_usage(Some(10), Some(100)).unwrap();
        sink.apply_replay_row(&source.export_snapshot().unwrap(), 1);
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(
            update.replay_baseline.is_none(),
            "metadata must not reset ongoing live animations"
        );
        let mut entries = vec![];
        cielon_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        assert_eq!(entries[0].id, "local-before");
        let version = source.doc().oplog_vv();
        source.push_message(&entry("historical")).unwrap();
        handle.doc().push_message(&entry("local-between")).unwrap();
        sink.apply_replay_row(
            &source
                .doc()
                .export(loro::ExportMode::updates(&version))
                .unwrap(),
            2,
        );
        handle.doc().push_message(&entry("local-after")).unwrap();
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        let baseline = update.replay_baseline.unwrap();
        assert_eq!(baseline.entries.len(), 1);
        assert!(baseline.entries.contains_key("historical"));
        cielon_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
        assert_eq!(entries.len(), 4);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn replay_preserves_each_watchers_opening_cutoff_without_consuming_live_text() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use cielon_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("cached-replay").unwrap();
        let sink =
            crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "cached-replay")
                .with_handle(Arc::downgrade(&handle));
        let source = cielon_doc::SessionDoc::init("cached-replay").unwrap();
        let mut writer = cielon_doc::SegmentWriter::begin(&source, "reply", "host", 0).unwrap();
        let text = |id: &str, value: &str| cielon_doc::MessagePart::Text {
            id: id.into(),
            text: value.into(),
        };
        let cached = text("body", "café histórico");
        writer.sync(&[cached.clone()]).unwrap();
        sink.apply_checkpoint(&source.export_snapshot().unwrap(), 0)
            .unwrap();
        let mut first = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let opening: cielon_doc::TranscriptUpdate =
            serde_json::from_value(first.next().await.unwrap()).unwrap();
        assert_eq!(
            opening.replay_baseline.unwrap().entries["reply"]["body"],
            "café histórico".len()
        );

        let live = text("body", "café histórico y nuevo");
        writer.sync(&[live.clone()]).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 1);
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), first.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(update.replay_baseline.is_none());
        let mut second = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        let opening: cielon_doc::TranscriptUpdate =
            serde_json::from_value(second.next().await.unwrap()).unwrap();
        assert_eq!(
            opening.replay_baseline.unwrap().entries["reply"]["body"],
            "café histórico y nuevo".len()
        );

        let mut parts = vec![live];
        for ix in 0..2 {
            let id = format!("recovered-{ix}");
            parts.push(text(&id, "otro bloque histórico"));
            writer.sync(&parts).unwrap();
            sink.apply_replay_row(&source.export_snapshot().unwrap(), 2 + ix);
            for (stream, expected) in [
                (&mut first, "café histórico".len()),
                (&mut second, "café histórico y nuevo".len()),
            ] {
                let update: cielon_doc::TranscriptUpdate = serde_json::from_value(
                    tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                        .await
                        .unwrap()
                        .unwrap(),
                )
                .unwrap();
                let baseline = update.replay_baseline.unwrap();
                assert_eq!(
                    baseline.entries["reply"].get("body"),
                    Some(&expected),
                    "replay must retain this watcher's opening cutoff, excluding later live bytes"
                );
                assert_eq!(
                    baseline.entries["reply"][&id],
                    "otro bloque histórico".len()
                );
                assert_eq!(baseline.entries["reply"].len(), 2 + ix as usize);
            }
        }
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn reopening_rearms_history_for_previously_live_text() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use cielon_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("reopen").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "reopen")
            .with_handle(Arc::downgrade(&handle));
        let source = cielon_doc::SessionDoc::init("reopen").unwrap();
        let mut writer = cielon_doc::SegmentWriter::begin(&source, "reply", "host", 0).unwrap();
        let part = |text: &str| cielon_doc::MessagePart::Text {
            id: "body".into(),
            text: text.into(),
        };
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        stream.next().await.unwrap();
        writer.sync(&[part("live")]).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 1);
        let _: serde_json::Value =
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap();
        drop(stream);
        let mut stream = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        stream.next().await.unwrap();
        writer.sync(&[part("live plus recovered")]).unwrap();
        sink.apply_replay_row(&source.export_snapshot().unwrap(), 2);
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            update.replay_baseline.unwrap().entries["reply"]["body"],
            "live plus recovered".len()
        );
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn part_patches_carry_a_reply_s_changed_calls_alone_when_asked_for() {
        use crate::doc_host::{DocHost, DocHostConfig};
        use cielon_sync::chat_client::ChatDocSink;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let host = DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        );
        let handle = host.open("parts").unwrap();
        let sink = crate::chat2_host::EngineChatSink::new(&handle.doc_arc(), store, "parts")
            .with_handle(Arc::downgrade(&handle));
        let source = cielon_doc::SessionDoc::init("parts").unwrap();
        let mut writer = cielon_doc::SegmentWriter::begin(&source, "reply", "host", 0).unwrap();
        let call = |i: usize, output: Option<&str>| -> cielon_doc::MessagePart {
            serde_json::from_value(serde_json::json!({
                "kind": "tool", "id": format!("t{i}"),
                "call": { "kind": "exec", "command": format!("echo {i}") },
                "resolved": output.is_some(), "output": output,
            }))
            .unwrap()
        };
        let mut calls: Vec<_> = (0..40).map(|i| call(i, Some("ok"))).collect();
        calls.push(call(40, None));
        writer.sync(&calls).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 1);
        let options = cielon_doc::DiffOptions { part_patches: true };
        let mut patched = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), options);
        let mut whole = doc_messages_stream(handle.watch_messages(), handle.doc_arc(), Default::default());
        async fn next(stream: &mut BoxStream<'static, serde_json::Value>) -> serde_json::Value {
            tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap()
        }
        let read = |value: serde_json::Value| serde_json::from_value::<cielon_doc::TranscriptUpdate>(value).unwrap();
        let (mut a, mut b) = (vec![], vec![]);
        cielon_doc::apply_transcript_frame(&mut a, read(next(&mut patched).await).frame).unwrap();
        cielon_doc::apply_transcript_frame(&mut b, read(next(&mut whole).await).frame).unwrap();
        calls[40] = call(40, Some("done"));
        calls.push(call(41, None));
        writer.sync(&calls).unwrap();
        sink.apply_row(&source.export_snapshot().unwrap(), 2);
        let value = next(&mut patched).await;
        assert!(value.get("upsert").is_none_or(|u| u.as_array().is_some_and(Vec::is_empty)), "{value}");
        let ids: Vec<_> = value["parts"].as_array().unwrap().iter().map(|p| p["part"]["id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(ids, ["t40", "t41"]);
        cielon_doc::apply_transcript_frame(&mut a, read(value).frame).unwrap();
        let value = next(&mut whole).await;
        assert!(value.get("parts").is_none(), "{value}");
        assert_eq!(value["upsert"].as_array().map(Vec::len), Some(1));
        cielon_doc::apply_transcript_frame(&mut b, read(value).frame).unwrap();
        assert_eq!(a, b);
        assert_eq!(a[0].parts.len(), 42);
        host.shutdown_workers().await;
    }

    #[tokio::test]
    async fn context_only_commits_reach_remote_watch_and_reconnect() {
        let host = cielon_doc::SessionDoc::init("context-chat").unwrap();
        host.update_context_usage(Some(42000), Some(200000))
            .unwrap();
        let remote = Arc::new(cielon_doc::SessionDoc::from_doc(loro::LoroDoc::new()));
        remote
            .doc()
            .import(&host.export_snapshot().unwrap())
            .unwrap();
        let (tx, rx) = watch::channel(crate::doc_host::TranscriptSnapshot::default());
        let mut stream = doc_messages_stream(rx, remote.clone(), Default::default());
        let first = stream.next().await.unwrap();
        assert_eq!(first["contextUsage"]["tokens"], 42000);
        assert!(first.get("reset").is_some());
        let version = host.doc().oplog_vv();
        host.update_context_usage(Some(0), None).unwrap();
        remote
            .doc()
            .import(
                &host
                    .doc()
                    .export(loro::ExportMode::updates(&version))
                    .unwrap(),
            )
            .unwrap();
        tx.send_replace(crate::doc_host::TranscriptSnapshot::default());
        let update = tokio::time::timeout(std::time::Duration::from_secs(1), stream.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(update["contextUsage"]["tokens"], 0);
        assert_eq!(update["contextUsage"]["window"], 200000);
        let mut reconnect = doc_messages_stream(tx.subscribe(), remote.clone(), Default::default());
        assert_eq!(
            reconnect.next().await.unwrap()["contextUsage"],
            update["contextUsage"]
        );
        remote.clear_context_usage().unwrap();
        tx.send_replace(crate::doc_host::TranscriptSnapshot::default());
        assert!(stream.next().await.unwrap()["contextUsage"].is_null());
    }
}

#[cfg(test)]
mod cold_open_tests {
    use super::*;
    use crate::doc_host::{DocHost, DocHostConfig};
    use futures::StreamExt;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use cielon_doc::{MessagePart, MessageRole, MessageStatus, SessionDoc, SessionMessageEntry};

    struct Words(u64);
    impl Words {
        const VOCAB: &'static [&'static str] = &[
            "the", "engine", "reads", "a", "chat", "document", "snapshot", "loro", "entry", "part",
            "tool", "output", "transcript", "frame", "tail", "known", "since", "cold", "warm",
            "cache", "import", "list", "container", "deep", "value", "json", "serialize", "hash",
            "order", "count", "delta", "upsert", "remove", "append", "reply", "assistant", "user",
            "prompt", "reasoning", "command", "cargo", "test", "build", "release", "window",
            "viewport", "skeleton", "latency", "milliseconds", "budget", "thread", "blocking",
        ];
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn text(&mut self, bytes: usize) -> String {
            let mut out = String::with_capacity(bytes + 16);
            while out.len() < bytes {
                let word = Self::VOCAB[(self.next() % Self::VOCAB.len() as u64) as usize];
                out.push_str(word);
                if self.next().is_multiple_of(5) {
                    out.push_str(&format!("{}", self.next() % 100_000));
                }
                out.push(if self.next().is_multiple_of(11) { '\n' } else { ' ' });
            }
            out
        }
    }

    fn synthetic_entry(i: usize, words: &mut Words) -> SessionMessageEntry {
        let id = format!("e{i:06}");
        if i.is_multiple_of(2) {
            return SessionMessageEntry {
                id: id.clone(),
                role: MessageRole::User,
                parts: vec![MessagePart::Text { id: format!("{id}-t"), text: words.text(300) }],
                created_at: i as i64,
                device_id: "host".into(),
                status: Some(MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            };
        }
        let mut parts = vec![MessagePart::Reasoning { id: format!("{id}-r"), text: words.text(900) }];
        parts.push(MessagePart::Text { id: format!("{id}-t0"), text: words.text(1200) });
        for call in 0..6 {
            parts.push(
                serde_json::from_value(serde_json::json!({
                    "kind": "tool",
                    "id": format!("{id}-c{call}"),
                    "call": { "kind": "exec", "command": words.text(60) },
                    "resolved": true,
                    "output": words.text(600),
                }))
                .unwrap(),
            );
        }
        parts.push(MessagePart::Text { id: format!("{id}-t1"), text: words.text(800) });
        SessionMessageEntry {
            id,
            role: MessageRole::Assistant,
            parts,
            created_at: i as i64,
            device_id: "host".into(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: Some(1_000),
            author_user_id: None,
            author_name: None,
            human_only: false,
        }
    }

    fn store_synthetic_chat(store: &cielon_sync::DocsStore, chat_id: &str, entries: usize) -> usize {
        let doc = SessionDoc::init(chat_id).unwrap();
        let mut words = Words(0x9e37_79b9_7f4a_7c15);
        for i in 0..entries {
            doc.push_message(&synthetic_entry(i, &mut words)).unwrap();
        }
        let bytes = doc.export_snapshot().unwrap();
        store
            .save_snapshot_with_cursor(chat_id, &bytes, 0, crate::chat2_host::CHAT2_DOC_EPOCH)
            .unwrap();
        bytes.len()
    }

    fn new_host(store: &Arc<cielon_sync::DocsStore>) -> DocHost {
        DocHost::new(
            store.clone(),
            DocHostConfig {
                device_id: "viewer".into(),
                default_harness: cielon_proto::HarnessId::Mock,
                edge: None,
            },
        )
    }

    fn known_of(entries: &[serde_json::Value]) -> Vec<(String, u64)> {
        entries
            .iter()
            .map(|e| (e["id"].as_str().unwrap().to_owned(), cielon_doc::entry_sum(e)))
            .collect()
    }

    async fn whole_transcript(store: &Arc<cielon_sync::DocsStore>, chat: &str) -> Vec<serde_json::Value> {
        let host = new_host(store);
        let handle = host.open(chat).unwrap();
        let rx = handle.watch_messages();
        let entries = rx.borrow().entries.clone();
        drop(rx);
        drop(handle);
        host.shutdown_workers().await;
        entries.iter().map(|e| serde_json::to_value(&**e).unwrap()).collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_reader_holding_rows_gets_a_cold_chats_newest_changes_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
        let chat = "long";
        assert!(store_synthetic_chat(&store, chat, 400) > 1 << 20);
        let whole: Vec<SessionMessageEntry> = whole_transcript(&store, chat)
            .await
            .into_iter()
            .map(|e| serde_json::from_value(e).unwrap())
            .collect();
        let n = whole.len();
        let mut held = whole[..n - 3].to_vec();
        for at in [11, n - 5] {
            assert!(held[at].parts.len() > 1, "a reply");
            held[at].parts.truncate(1);
        }
        let known: Vec<(String, u64)> =
            held.iter().map(|e| (e.id.clone(), cielon_doc::entry_sum_of(e))).collect();

        let host = new_host(&store);
        let handle = host.open(chat).unwrap();
        let blocked = handle.clone();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = std::thread::spawn(move || {
            blocked.import_transcript(|| {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });
        locked_rx.recv().unwrap();
        let options = cielon_doc::DiffOptions { part_patches: true };
        let mut stream = tokio::time::timeout(
            Duration::from_secs(5),
            since_doc_messages_stream(host.clone(), chat.into(), options, known.clone()),
        )
        .await
        .expect("the first frame mustn't wait on the whole read")
        .unwrap();
        let preview = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("the first frame mustn't wait on the whole read")
            .unwrap();
        release_tx.send(()).unwrap();
        blocker.join().unwrap();
        assert_eq!(preview["historyPending"], true);
        assert!(preview.get("since").is_none());
        let ids: Vec<&str> =
            preview["reset"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
        let newest: Vec<&str> = [n - 5, n - 3, n - 2, n - 1].iter().map(|&i| whole[i].id.as_str()).collect();
        assert_eq!(ids, newest, "of the newest entries, only what changed");
        let mut rows = held.clone();
        for entry in preview["reset"].as_array().unwrap() {
            let entry: SessionMessageEntry = serde_json::from_value(entry.clone()).unwrap();
            match rows.iter_mut().find(|e| e.id == entry.id) {
                Some(row) => *row = entry,
                None => rows.push(entry),
            }
        }
        let since = stream.next().await.unwrap();
        assert_eq!(since["since"], true);
        let upserts: Vec<&str> =
            since["upsert"].as_array().unwrap().iter().map(|u| u["entry"]["id"].as_str().unwrap()).collect();
        assert_eq!(upserts, [whole[11].id.as_str()], "the older change, nothing of the tail again");
        let order = since["orderSum"].as_u64();
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(since).unwrap();
        cielon_doc::apply_transcript_frame(&mut rows, update.frame).unwrap();
        assert_eq!(rows, whole);
        assert_eq!(order, Some(cielon_doc::order_sum(rows.iter().map(|e| e.id.as_str()))));
        handle.write_user_message("live", "after", 1).unwrap();
        let live = tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap().unwrap();
        let update: cielon_doc::TranscriptUpdate = serde_json::from_value(live).unwrap();
        cielon_doc::apply_transcript_frame(&mut rows, update.frame).unwrap();
        assert_eq!(rows.len(), n + 1);
        assert_eq!(rows.last().unwrap().id, "live");
        drop(stream);

        let mut known: Vec<(String, u64)> =
            rows.iter().map(|e| (e.id.clone(), cielon_doc::entry_sum_of(e))).collect();
        known[11].1 = 0;
        let mut again = since_doc_messages_stream(host.clone(), chat.into(), options, known).await.unwrap();
        let first = again.next().await.unwrap();
        assert_eq!(first["since"], true);
        assert!(first.get("historyPending").is_none());
        assert_eq!(first["upsert"][0]["entry"]["id"], whole[11].id.as_str());
        drop(again);
        drop(handle);
        host.shutdown_workers().await;
    }

    fn median(mut v: Vec<Duration>) -> Duration {
        v.sort();
        v[v.len() / 2]
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "benchmark: builds tens of MB of chat"]
    async fn cold_open_first_frame_bench() {
        const RUNS: usize = 7;
        let sizes: Vec<usize> = std::env::var("CIELON_COLD_OPEN_ENTRIES")
            .or_else(|_| std::env::var("ZERON_COLD_OPEN_ENTRIES"))
            .ok()
            .map(|v| v.split(',').map(|n| n.parse().unwrap()).collect())
            .unwrap_or_else(|| vec![4_000, 20_000]);
        for entries in sizes {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(cielon_sync::DocsStore::open(dir.path()).unwrap());
            let chat = "bench";
            let built = Instant::now();
            let snapshot = store_synthetic_chat(&store, chat, entries);
            let whole = whole_transcript(&store, chat).await;
            let json_bytes: usize = whole.iter().map(|e| e.to_string().len()).sum();
            let known = known_of(&whole[..whole.len() - 3]);
            eprintln!(
                "\n{entries} entries: snapshot {:.1} MB, transcript JSON {:.1} MB (built in {:.1?})",
                snapshot as f64 / 1e6,
                json_bytes as f64 / 1e6,
                built.elapsed()
            );
            let mut opens = Vec::new();
            for _ in 0..RUNS {
                let host = new_host(&store);
                let start = Instant::now();
                let handle = tokio::task::spawn_blocking({
                    let host = host.clone();
                    move || host.open(chat).unwrap()
                })
                .await
                .unwrap();
                opens.push(start.elapsed());
                drop(handle);
                host.shutdown_workers().await;
            }
            eprintln!("  open alone (load + import)  {:>8.1?}", median(opens));
            let mut results = Vec::new();
            for scenario in ["(a) opening tail, cold", "(b) known, cold", "(b) known, warm"] {
                let (mut first, mut rest, mut bytes) = (Vec::new(), Vec::new(), (0, 0));
                for _ in 0..RUNS {
                    let host = new_host(&store);
                    let options = cielon_doc::DiffOptions { part_patches: true };
                    if scenario.ends_with("warm") {
                        let mut viewed =
                            since_doc_messages_stream(host.clone(), chat.into(), options, known.clone())
                                .await
                                .unwrap();
                        while let Some(frame) = viewed.next().await {
                            if frame.get("historyPending").is_none() {
                                break;
                            }
                        }
                    }
                    let start = Instant::now();
                    let mut stream = if scenario.starts_with("(a)") {
                        opening_doc_messages_stream(host.clone(), chat.into(), options).await.unwrap()
                    } else {
                        since_doc_messages_stream(host.clone(), chat.into(), options, known.clone())
                            .await
                            .unwrap()
                    };
                    let frame = stream.next().await.unwrap();
                    bytes.0 = serde_json::to_vec(&frame).unwrap().len();
                    first.push(start.elapsed());
                    if frame.get("historyPending").is_some() {
                        let frame = stream.next().await.unwrap();
                        bytes.1 = serde_json::to_vec(&frame).unwrap().len();
                    }
                    rest.push(start.elapsed());
                    drop(stream);
                    host.shutdown_workers().await;
                }
                results.push((scenario, median(first), median(rest), bytes));
            }
            for (scenario, first, rest, (first_bytes, rest_bytes)) in results {
                eprintln!(
                    "  {scenario:<24} first frame {first:>8.1?} ({first_bytes} B)   whole history {rest:>8.1?} ({rest_bytes} B)"
                );
            }
        }
    }

    #[tokio::test]
    async fn shared_chat_absent_from_registry_opens_and_blocks_viewer_writes() {
        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            root.path(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();

        let chat_id = "remote-shared-1";
        assert!(core.workspace.chat(chat_id).unwrap().is_none());

        let mut share = cielon_proto::ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "owner-1".into(),
            host_device_id: "remote-host-dev".into(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Remote shared session".into(),
            org_role: cielon_proto::OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 1000,
            role: cielon_proto::ShareRole::Viewer,
            members: Vec::new(),
            supports_control_grants: false,
            owner_driven_reason: None,
        };
        core.org_sync.seed_shares_for_test(vec![share.clone()]);
        let rpc = core.rpc_service();

        // Can open and subscribe WatchDocMessages / WatchQueue without a local WorkspaceStore row!
        let handle = core.doc_host.open(chat_id).unwrap();
        assert!(!core.doc_host.is_host(chat_id));
        assert!(core.doc_host.is_read_only(chat_id));
        assert_eq!(
            core.doc_host.remote_host_for(chat_id).as_deref(),
            Some("remote-host-dev")
        );
        assert!(!core.doc_host.can_post_checkpoint(&handle, "bootstrap"));

        let RpcReply::Stream(mut stream) = rpc
            .handle(
                methods::WATCH_DOC_MESSAGES,
                serde_json::json!({ "chatId": chat_id }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchDocMessages stream");
        };
        let first_frame = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap();
        let first_update: cielon_doc::TranscriptUpdate = serde_json::from_value(first_frame).unwrap();
        let mut decoded_entries = Vec::new();
        cielon_doc::apply_transcript_frame(&mut decoded_entries, first_update.frame).unwrap();
        drop(stream);

        // Viewer writes MUST fail with RpcError::PermissionDenied("read_only").
        let queue_msg_err = rpc
            .handle(
                methods::QUEUE_MESSAGE,
                serde_json::json!({
                    "chatId": chat_id,
                    "text": "should be blocked",
                    "attachments": []
                }),
            )
            .await
            .err()
            .expect("viewer QueueMessage must fail");
        assert!(matches!(queue_msg_err, RpcError::PermissionDenied(ref m) if m == "read_only"));

        let queue_cmd_err = rpc
            .handle(
                methods::QUEUE_COMMAND,
                serde_json::json!({
                    "chatId": chat_id,
                    "command": { "type": "cancel" }
                }),
            )
            .await
            .err()
            .expect("viewer QueueCommand must fail");
        assert!(matches!(queue_cmd_err, RpcError::PermissionDenied(ref m) if m == "read_only"));

        let send_now_err = rpc
            .handle(
                methods::SEND_QUEUED_MESSAGE_NOW,
                serde_json::json!({
                    "chatId": chat_id,
                    "id": "q1"
                }),
            )
            .await
            .err()
            .expect("viewer SendQueuedMessageNow must fail");
        assert!(matches!(send_now_err, RpcError::PermissionDenied(ref m) if m == "read_only"));

        let steer_now_err = rpc
            .handle(
                methods::STEER_QUEUED_MESSAGE_NOW,
                serde_json::json!({
                    "chatId": chat_id,
                    "id": "q1"
                }),
            )
            .await
            .err()
            .expect("viewer SteerQueuedMessageNow must fail");
        assert!(matches!(steer_now_err, RpcError::PermissionDenied(ref m) if m == "read_only"));

        let edit_err = rpc
            .handle(
                methods::UPDATE_QUEUED_MESSAGE,
                serde_json::json!({
                    "chatId": chat_id,
                    "id": "q1",
                    "text": "edited"
                }),
            )
            .await
            .err()
            .expect("viewer UpdateQueuedMessage must fail");
        assert!(matches!(edit_err, RpcError::PermissionDenied(ref m) if m == "read_only"));

        // Promote to Driver -> QueueMessage works cleanly.
        share.role = cielon_proto::ShareRole::Driver;
        core.org_sync.seed_shares_for_test(vec![share.clone()]);
        assert!(!core.doc_host.is_read_only(chat_id));
        let ok_reply = rpc
            .handle(
                methods::QUEUE_MESSAGE,
                serde_json::json!({
                    "chatId": chat_id,
                    "text": "driver can queue",
                    "attachments": []
                }),
            )
            .await
            .unwrap();
        let RpcReply::Value(val) = ok_reply else {
            panic!("expected value");
        };
        assert!(val["id"].as_str().is_some());

        // Freeze session -> Driver writes are blocked with PermissionDenied("read_only").
        share.frozen = true;
        core.org_sync.seed_shares_for_test(vec![share]);
        let frozen_err = rpc
            .handle(
                methods::QUEUE_MESSAGE,
                serde_json::json!({
                    "chatId": chat_id,
                    "text": "frozen blocked",
                    "attachments": []
                }),
            )
            .await
            .err()
            .expect("frozen QueueMessage must fail");
        assert!(matches!(frozen_err, RpcError::PermissionDenied(ref m) if m == "read_only"));

        core.shutdown().await;
    }

    #[tokio::test]
    async fn multiplayer_share_comment_presence_and_child_delegation_rpcs() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let recorded_children: Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let comments_db: Arc<std::sync::Mutex<Vec<cielon_proto::SessionComment>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let reactions_db: Arc<std::sync::Mutex<Vec<cielon_proto::MessageReaction>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let proposals_db: Arc<std::sync::Mutex<Vec<cielon_proto::SessionProposal>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let control_grants_db: Arc<std::sync::Mutex<Vec<cielon_proto::ControlGrant>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let room_head_db: Arc<std::sync::atomic::AtomicU64> =
            Arc::new(std::sync::atomic::AtomicU64::new(10));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let children_srv = recorded_children.clone();
        let comments_srv = comments_db.clone();
        let reactions_srv = reactions_db.clone();
        let proposals_srv = proposals_db.clone();
        let control_grants_srv = control_grants_db.clone();
        let room_head_srv = room_head_db.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let children = children_srv.clone();
                let comments = comments_srv.clone();
                let reactions = reactions_srv.clone();
                let proposals = proposals_srv.clone();
                let control_grants = control_grants_srv.clone();
                let room_head = room_head_srv.clone();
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
                    let (method, path, content_len) = {
                        let header_str = String::from_utf8_lossy(&raw[..header_end]);
                        let mut lines = header_str.lines();
                        let req_line = lines.next().unwrap_or("");
                        let mut parts = req_line.split_whitespace();
                        let method = parts.next().unwrap_or("GET").to_string();
                        let path_q = parts.next().unwrap_or("/");
                        let path = path_q.split('?').next().unwrap_or("/").to_string();
                        let content_len = lines
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        (method, path, content_len)
                    };
                    while raw.len() < header_end + content_len {
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&buf[..n]);
                    }
                    let body: serde_json::Value =
                        serde_json::from_slice(&raw[header_end..header_end + content_len])
                            .unwrap_or_default();

                    let (status, resp_body) = if path == "/org/org-1/shares/children"
                        && method == "POST"
                    {
                        children.lock().unwrap().push(body.clone());
                        ("200 OK", body)
                    } else if path == "/chat2/parent-chat/comments" && method == "GET" {
                        let list = comments.lock().unwrap().clone();
                        let head = list.iter().map(|c| c.seq).max().unwrap_or(0);
                        (
                            "200 OK",
                            serde_json::json!({ "comments": list, "headSeq": head }),
                        )
                    } else if path == "/chat2/parent-chat/comments" && method == "POST" {
                        let mut list = comments.lock().unwrap();
                        let seq = (list.len() as u64) + 1;
                        let c = cielon_proto::SessionComment {
                            seq,
                            rev_seq: None,
                            id: format!("c-{seq}"),
                            chat_id: "parent-chat".into(),
                            author_user_id: "u1".into(),
                            body: body["body"].as_str().unwrap_or("").into(),
                            reply_to_message_id: body["replyToMessageId"]
                                .as_str()
                                .map(ToOwned::to_owned),
                            mentions: serde_json::from_value(body["mentions"].clone())
                                .unwrap_or_default(),
                            created_at: 1000,
                            edited_at: None,
                            deleted_at: None,
                            anchor: serde_json::from_value(body["anchor"].clone()).ok(),
                            ..Default::default()
                        };
                        list.push(c.clone());
                        ("200 OK", serde_json::json!({ "comment": c }))
                    } else if let Some(cid) = path.strip_prefix("/chat2/parent-chat/comments/") {
                        let mut list = comments.lock().unwrap();
                        let found = list.iter_mut().find(|c| c.id == cid).cloned();
                        match (method.as_str(), found) {
                            ("PATCH", Some(_)) => {
                                let item = list.iter_mut().find(|c| c.id == cid).unwrap();
                                let next_rev = item.watermark() + 1;
                                item.rev_seq = Some(next_rev);
                                if let Some(text) = body.get("body").and_then(|v| v.as_str()) {
                                    item.body = text.into();
                                    item.edited_at = Some(2000);
                                }
                                if let Some(resolved) = body.get("resolved").and_then(|v| v.as_bool()) {
                                    if resolved {
                                        item.resolved_at = Some(2100);
                                        item.resolved_by_user_id = Some("u1".into());
                                    } else {
                                        item.resolved_at = None;
                                        item.resolved_by_user_id = None;
                                    }
                                }
                                if let Some(review) = body.get("review").and_then(|v| v.as_object()) {
                                    if let Some(req_id) = review.get("requestMessageId").and_then(|v| v.as_str()) {
                                        item.reviewed_request_message_id = Some(req_id.into());
                                        item.reviewed_by_user_id = Some("u1".into());
                                        item.reviewed_at = Some(2200);
                                    }
                                    if let Some(res_id) = review.get("resultMessageId").and_then(|v| v.as_str()) {
                                        item.reviewed_result_message_id = Some(res_id.into());
                                    }
                                }
                                ("200 OK", serde_json::json!({ "comment": item.clone() }))
                            }
                            ("DELETE", Some(_)) => {
                                let item = list.iter_mut().find(|c| c.id == cid).unwrap();
                                item.rev_seq = Some(item.watermark() + 1);
                                item.deleted_at = Some(3000);
                                ("200 OK", serde_json::json!({ "comment": item.clone() }))
                            }
                            _ => ("404 Not Found", serde_json::json!({ "error": "not_found" })),
                        }
                    } else if path == "/chat2/parent-chat/reactions" && method == "GET" {
                        let list = reactions.lock().unwrap().clone();
                        let head = list.iter().map(|r| r.watermark()).max().unwrap_or(0);
                        (
                            "200 OK",
                            serde_json::json!({ "reactions": list, "headSeq": head }),
                        )
                    } else if path == "/chat2/parent-chat/reactions" && method == "POST" {
                        let mut list = reactions.lock().unwrap();
                        let msg_id = body["messageId"].as_str().unwrap_or("").to_string();
                        let emoji = body["emoji"].as_str().unwrap_or("").to_string();
                        let next_rev = list.iter().map(|r| r.watermark()).max().unwrap_or(0) + 1;
                        if let Some(existing) = list.iter_mut().find(|r| r.message_id == msg_id && r.user_id == "u1" && r.emoji == emoji) {
                            existing.removed_at = None;
                            existing.rev_seq = Some(next_rev);
                            ("200 OK", serde_json::json!({ "ok": true, "reaction": existing.clone() }))
                        } else {
                            let seq = (list.len() as u64) + 1;
                            let r = cielon_proto::MessageReaction {
                                seq,
                                rev_seq: Some(next_rev),
                                chat_id: "parent-chat".into(),
                                message_id: msg_id,
                                user_id: "u1".into(),
                                emoji,
                                created_at: 4000,
                                removed_at: None,
                            };
                            list.push(r.clone());
                            ("200 OK", serde_json::json!({ "ok": true, "reaction": r }))
                        }
                    } else if path == "/chat2/parent-chat/reactions" && method == "DELETE" {
                        let mut list = reactions.lock().unwrap();
                        let msg_id = body["messageId"].as_str().unwrap_or("");
                        let emoji = body["emoji"].as_str().unwrap_or("");
                        let next_rev = list.iter().map(|r| r.watermark()).max().unwrap_or(0) + 1;
                        if let Some(existing) = list.iter_mut().find(|r| r.message_id == msg_id && r.user_id == "u1" && r.emoji == emoji) {
                            existing.removed_at = Some(4100);
                            existing.rev_seq = Some(next_rev);
                            ("200 OK", serde_json::json!({ "ok": true, "reaction": existing.clone() }))
                        } else {
                            ("200 OK", serde_json::json!({ "ok": true, "reaction": serde_json::Value::Null }))
                        }
                    } else if path == "/chat2/parent-chat/proposals" && method == "GET" {
                        let list = proposals.lock().unwrap().clone();
                        let head = list.iter().map(|p| p.watermark()).max().unwrap_or(0);
                        let rh = room_head.load(std::sync::atomic::Ordering::Relaxed);
                        (
                            "200 OK",
                            serde_json::json!({
                                "proposals": list,
                                "headSeq": head,
                                "currentRoomHeadSeq": rh
                            }),
                        )
                    } else if path == "/chat2/parent-chat/proposals" && method == "POST" {
                        let mut list = proposals.lock().unwrap();
                        let seq = (list.len() as u64) + 1;
                        let rev = list.iter().map(|p| p.watermark()).max().unwrap_or(0) + 1;
                        let changes: Vec<cielon_proto::ProposalChange> = body
                            .get("changes")
                            .and_then(|v| serde_json::from_value(v.clone()).ok())
                            .unwrap_or_default();
                        let prop = cielon_proto::SessionProposal {
                            seq,
                            rev_seq: Some(rev),
                            id: format!("prop-{seq}"),
                            chat_id: "parent-chat".into(),
                            author_user_id: "u2".into(),
                            title: body["title"].as_str().unwrap_or("").to_string(),
                            rationale: body["rationale"].as_str().unwrap_or("").to_string(),
                            test_evidence: body["testEvidence"].as_str().map(ToOwned::to_owned),
                            base_message_id: body["baseMessageId"].as_str().map(ToOwned::to_owned),
                            base_head_seq: body["baseHeadSeq"].as_u64(),
                            base_branch: body["baseBranch"].as_str().map(ToOwned::to_owned),
                            changes,
                            status: cielon_proto::ProposalStatus::Open,
                            created_at: 5000,
                            updated_at: 5000,
                            decided_at: None,
                            decided_by_user_id: None,
                            decision_note: None,
                            applied_request_message_id: None,
                            applied_result_message_id: None,
                            applied_by_user_id: None,
                            applied_at: None,
                        };
                        list.push(prop.clone());
                        let rh = room_head.load(std::sync::atomic::Ordering::Relaxed);
                        (
                            "201 Created",
                            serde_json::json!({
                                "proposal": prop,
                                "duplicate": false,
                                "currentRoomHeadSeq": rh
                            }),
                        )
                    } else if let Some(pid) = path.strip_prefix("/chat2/parent-chat/proposals/") && method == "PATCH" {
                        let mut list = proposals.lock().unwrap();
                        let rh = room_head.load(std::sync::atomic::Ordering::Relaxed);
                        let next_rev = list.iter().map(|p| p.watermark()).max().unwrap_or(0) + 1;
                        if let Some(item) = list.iter_mut().find(|p| p.id == pid) {
                            let action = body["action"].as_str().unwrap_or("");
                            let ack = body["acknowledgeStale"].as_bool() == Some(true);
                            if action == "accept"
                                && !ack
                                && item.base_head_seq.is_some_and(|b| rh > b)
                            {
                                (
                                    "409 Conflict",
                                    serde_json::json!({
                                        "error": "stale_base",
                                        "baseHeadSeq": item.base_head_seq,
                                        "currentRoomHeadSeq": rh,
                                        "proposal": item.clone()
                                    }),
                                )
                            } else if action == "accept" {
                                item.rev_seq = Some(next_rev);
                                item.status = cielon_proto::ProposalStatus::Accepted;
                                item.decided_at = Some(5100);
                                item.decided_by_user_id = Some("u1".into());
                                item.updated_at = 5100;
                                (
                                    "200 OK",
                                    serde_json::json!({
                                        "proposal": item.clone(),
                                        "changed": true,
                                        "idempotent": false,
                                        "currentRoomHeadSeq": rh
                                    }),
                                )
                            } else {
                                ("400 Bad Request", serde_json::json!({ "error": "invalid" }))
                            }
                        } else {
                            ("404 Not Found", serde_json::json!({ "error": "not_found" }))
                        }
                    } else if path == "/chat2/parent-chat/control-grants" && method == "GET" {
                        let list = control_grants.lock().unwrap().clone();
                        let head = list.iter().map(|g| g.watermark()).max().unwrap_or(0);
                        (
                            "200 OK",
                            serde_json::json!({
                                "grants": list,
                                "headSeq": head,
                                "activeGrant": serde_json::Value::Null,
                                "supportsControlGrants": true
                            }),
                        )
                    } else if path == "/chat2/parent-chat/control-grants" && method == "POST" {
                        let mut list = control_grants.lock().unwrap();
                        let seq = (list.len() as u64) + 1;
                        let rev = list.iter().map(|g| g.watermark()).max().unwrap_or(0) + 1;
                        let scope: cielon_proto::ControlGrantScope = serde_json::from_value(
                            body.get("scope").cloned().unwrap_or(serde_json::json!("one_turn")),
                        )
                        .unwrap_or(cielon_proto::ControlGrantScope::OneTurn);
                        let g = cielon_proto::ControlGrant {
                            seq,
                            rev_seq: Some(rev),
                            id: format!("cg-{seq}"),
                            chat_id: "parent-chat".into(),
                            requester_user_id: "u2".into(),
                            scope,
                            status: cielon_proto::ControlGrantStatus::Pending,
                            reason: body["reason"].as_str().map(ToOwned::to_owned),
                            created_at: 6000,
                            updated_at: 6000,
                            max_turns: if scope == cielon_proto::ControlGrantScope::OneTurn {
                                Some(1)
                            } else {
                                None
                            },
                            ..Default::default()
                        };
                        list.push(g.clone());
                        (
                            "201 Created",
                            serde_json::json!({ "grant": g, "idempotent": false }),
                        )
                    } else if let Some(gid) =
                        path.strip_prefix("/chat2/parent-chat/control-grants/")
                        && method == "PATCH"
                    {
                        let mut list = control_grants.lock().unwrap();
                        let next_rev = list.iter().map(|g| g.watermark()).max().unwrap_or(0) + 1;
                        if let Some(item) = list.iter_mut().find(|g| g.id == gid) {
                            let action = body["action"].as_str().unwrap_or("");
                            if action == "approve"
                                && body["confirmLocalDriver"].as_bool() != Some(true)
                            {
                                (
                                    "400 Bad Request",
                                    serde_json::json!({ "error": "local_driver_confirmation_required" }),
                                )
                            } else if action == "approve" {
                                item.rev_seq = Some(next_rev);
                                item.status = cielon_proto::ControlGrantStatus::Approved;
                                item.decided_at = Some(6100);
                                item.decided_by_user_id = Some("u1".into());
                                item.updated_at = 6100;
                                (
                                    "200 OK",
                                    serde_json::json!({
                                        "grant": item.clone(),
                                        "changed": true,
                                        "idempotent": false
                                    }),
                                )
                            } else if action == "revoke" {
                                item.rev_seq = Some(next_rev);
                                item.status = cielon_proto::ControlGrantStatus::Revoked;
                                item.revoked_at = Some(6200);
                                item.revoked_by_user_id = Some("u1".into());
                                item.updated_at = 6200;
                                (
                                    "200 OK",
                                    serde_json::json!({
                                        "grant": item.clone(),
                                        "changed": true,
                                        "idempotent": false
                                    }),
                                )
                            } else {
                                ("400 Bad Request", serde_json::json!({ "error": "invalid_action" }))
                            }
                        } else {
                            ("404 Not Found", serde_json::json!({ "error": "not_found" }))
                        }
                    } else {
                        ("404 Not Found", serde_json::json!({ "error": "not_found" }))
                    };

                    let json_str = resp_body.to_string();
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_str}",
                        json_str.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::default_registry());
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("local-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
        )
        .unwrap();
        let local_dev = core.device_id.clone();
        core.workspace
            .create_chat("parent-chat", None, Some(&local_dev), None, None)
            .unwrap();

        let parent_share = cielon_proto::ShareSummary {
            chat_id: "parent-chat".into(),
            root_chat_id: "parent-chat".into(),
            org_id: "org-1".into(),
            owner_user_id: "u1".into(),
            host_device_id: local_dev.clone(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Parent".into(),
            org_role: cielon_proto::OrgShareRole::Viewer,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: cielon_proto::ShareRole::Owner,
            members: Vec::new(),
            supports_control_grants: true,
            owner_driven_reason: None,
        };
        core.org_sync.seed_shares_for_test(vec![parent_share]);
        let rpc = core.rpc_service();

        // WatchSharedChats emits initial snapshot
        let RpcReply::Stream(mut shares_stream) = rpc
            .handle(methods::WATCH_SHARED_CHATS, serde_json::json!({}))
            .await
            .unwrap()
        else {
            panic!("expected WatchSharedChats stream");
        };
        let snap = shares_stream.next().await.unwrap();
        let shares_feed: cielon_proto::SharesFeedSnapshot = serde_json::from_value(snap).unwrap();
        assert_eq!(shares_feed.state, cielon_proto::SubscriptionState::Ready);
        assert_eq!(shares_feed.shares[0].chat_id, "parent-chat");
        drop(shares_stream);

        // WatchChatComments + Post/Edit/DeleteChatComment
        let RpcReply::Stream(mut comment_stream) = rpc
            .handle(
                methods::WATCH_CHAT_COMMENTS,
                serde_json::json!({ "chatId": "parent-chat" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatComments stream");
        };
        let init_comments = comment_stream.next().await.unwrap();
        let init_snap: cielon_proto::CommentsFeedSnapshot =
            serde_json::from_value(init_comments).unwrap();
        assert_eq!(init_snap.state, cielon_proto::SubscriptionState::Ready);
        assert_eq!(init_snap.chat_id, "parent-chat");
        assert!(init_snap.comments.is_empty());

        let posted = rpc
            .handle(
                methods::POST_CHAT_COMMENT,
                serde_json::json!({
                    "chatId": "parent-chat",
                    "body": "hello world",
                    "mentions": ["u2"],
                    "anchor": {
                        "kind": "code",
                        "filePath": "src/lib.rs",
                        "startLine": 10,
                        "endLine": 14,
                        "revision": "rev-1",
                        "excerpt": "fn check()"
                    }
                }),
            )
            .await
            .unwrap();
        let RpcReply::Value(posted_val) = posted else {
            panic!("expected value");
        };
        assert_eq!(posted_val["comment"]["id"], "c-1");
        assert_eq!(posted_val["comment"]["anchor"]["kind"], "code");
        let stream_after_post = tokio::time::timeout(Duration::from_secs(2), comment_stream.next())
            .await
            .unwrap()
            .unwrap();
        let post_snap: cielon_proto::CommentsFeedSnapshot =
            serde_json::from_value(stream_after_post).unwrap();
        assert_eq!(post_snap.state, cielon_proto::SubscriptionState::Ready);
        assert_eq!(post_snap.comments[0].body, "hello world");
        assert!(matches!(
            post_snap.comments[0].anchor,
            Some(cielon_proto::CommentAnchor::Code { start_line: 10, .. })
        ));

        let linked = rpc
            .handle(
                methods::LINK_CHAT_COMMENT_REVIEW,
                serde_json::json!({
                    "chatId": "parent-chat",
                    "commentId": "c-1",
                    "requestMessageId": "m-req-1",
                    "resultMessageId": "m-res-1"
                }),
            )
            .await
            .unwrap();
        let RpcReply::Value(linked_val) = linked else {
            panic!("expected value");
        };
        assert_eq!(linked_val["comment"]["reviewedRequestMessageId"], "m-req-1");
        assert_eq!(linked_val["comment"]["reviewedResultMessageId"], "m-res-1");

        let resolved = rpc
            .handle(
                methods::RESOLVE_CHAT_COMMENT,
                serde_json::json!({ "chatId": "parent-chat", "commentId": "c-1", "resolved": true }),
            )
            .await
            .unwrap();
        let RpcReply::Value(resolved_val) = resolved else {
            panic!("expected value");
        };
        assert_eq!(resolved_val["comment"]["resolvedByUserId"], "u1");
        let reopened = rpc
            .handle(
                methods::RESOLVE_CHAT_COMMENT,
                serde_json::json!({ "chatId": "parent-chat", "commentId": "c-1", "resolved": false }),
            )
            .await
            .unwrap();
        let RpcReply::Value(reopened_val) = reopened else {
            panic!("expected value");
        };
        assert!(reopened_val["comment"].get("resolvedAt").is_none());

        let edited = rpc
            .handle(
                methods::EDIT_CHAT_COMMENT,
                serde_json::json!({ "chatId": "parent-chat", "commentId": "c-1", "body": "edited body" }),
            )
            .await
            .unwrap();
        let RpcReply::Value(edited_val) = edited else {
            panic!("expected value");
        };
        assert_eq!(edited_val["comment"]["body"], "edited body");
        let deleted = rpc
            .handle(
                methods::DELETE_CHAT_COMMENT,
                serde_json::json!({ "chatId": "parent-chat", "commentId": "c-1" }),
            )
            .await
            .unwrap();
        let RpcReply::Value(deleted_val) = deleted else {
            panic!("expected value");
        };
        assert_eq!(deleted_val["comment"]["deletedAt"], 3000);
        drop(comment_stream);

        // WatchChatReactions + Add/RemoveChatReaction
        let RpcReply::Stream(mut reaction_stream) = rpc
            .handle(
                methods::WATCH_CHAT_REACTIONS,
                serde_json::json!({ "chatId": "parent-chat" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatReactions stream");
        };
        let init_r: cielon_proto::ReactionsFeedSnapshot =
            serde_json::from_value(reaction_stream.next().await.unwrap()).unwrap();
        assert_eq!(init_r.state, cielon_proto::SubscriptionState::Ready);
        assert!(init_r.reactions.is_empty());

        let added_r = rpc
            .handle(
                methods::ADD_CHAT_REACTION,
                serde_json::json!({ "chatId": "parent-chat", "messageId": "m-1", "emoji": "👍" }),
            )
            .await
            .unwrap();
        let RpcReply::Value(added_r_val) = added_r else {
            panic!("expected value");
        };
        assert_eq!(added_r_val["reaction"]["emoji"], "👍");
        let after_add_r: cielon_proto::ReactionsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), reaction_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_add_r.reactions.len(), 1);
        assert_eq!(after_add_r.reactions[0].removed_at, None);

        rpc.handle(
            methods::REMOVE_CHAT_REACTION,
            serde_json::json!({ "chatId": "parent-chat", "messageId": "m-1", "emoji": "👍" }),
        )
        .await
        .unwrap();
        let after_rm_r: cielon_proto::ReactionsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), reaction_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_rm_r.reactions[0].removed_at, Some(4100));
        drop(reaction_stream);

        // WatchChatProposals + CreateChatProposal + stale_base 409 convergence + acknowledged accept
        let RpcReply::Stream(mut prop_stream) = rpc
            .handle(
                methods::WATCH_CHAT_PROPOSALS,
                serde_json::json!({ "chatId": "parent-chat" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatProposals stream");
        };
        let init_p: cielon_proto::ProposalsFeedSnapshot =
            serde_json::from_value(prop_stream.next().await.unwrap()).unwrap();
        assert_eq!(init_p.state, cielon_proto::SubscriptionState::Ready);
        assert_eq!(init_p.current_room_head_seq, 10);
        assert!(init_p.proposals.is_empty());

        let created_p = rpc
            .handle(
                methods::CREATE_CHAT_PROPOSAL,
                serde_json::json!({
                    "chatId": "parent-chat",
                    "title": "Fix timeout",
                    "rationale": "Prevent hang",
                    "testEvidence": "cargo test: ok",
                    "baseMessageId": "m-1",
                    "baseHeadSeq": 10,
                    "baseBranch": "main",
                    "changes": [{
                        "id": "c1",
                        "kind": "diff",
                        "filePath": "src/http.rs",
                        "diffText": "+timeout(5)"
                    }]
                }),
            )
            .await
            .unwrap();
        let RpcReply::Value(created_p_val) = created_p else {
            panic!("expected value");
        };
        let prop_id = created_p_val["proposal"]["id"].as_str().unwrap().to_string();
        let after_create_p: cielon_proto::ProposalsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), prop_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_create_p.proposals.len(), 1);
        assert_eq!(after_create_p.proposals[0].id, prop_id);

        // Advance room head seq -> accept without acknowledgeStale fails with stale_base AND pushes new room head to stream.
        room_head_db.store(14, std::sync::atomic::Ordering::Relaxed);
        let stale_err = match rpc
            .handle(
                methods::UPDATE_CHAT_PROPOSAL,
                serde_json::json!({
                    "chatId": "parent-chat",
                    "proposalId": prop_id,
                    "action": "accept"
                }),
            )
            .await
        {
            Err(err) => err,
            Ok(_) => panic!("expected stale_base error"),
        };
        assert!(stale_err.to_string().contains("stale_base"));
        let after_stale_p: cielon_proto::ProposalsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), prop_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_stale_p.current_room_head_seq, 14);

        // Explicit acknowledgeStale succeeds and updates stream to accepted.
        rpc.handle(
            methods::UPDATE_CHAT_PROPOSAL,
            serde_json::json!({
                "chatId": "parent-chat",
                "proposalId": prop_id,
                "action": "accept",
                "acknowledgeStale": true
            }),
        )
        .await
        .unwrap();
        let after_accept_p: cielon_proto::ProposalsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), prop_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            after_accept_p.proposals[0].status,
            cielon_proto::ProposalStatus::Accepted
        );
        drop(prop_stream);

        // WatchChatControlGrants + RequestChatControl + local confirmation guard + Approve + Revoke
        let RpcReply::Stream(mut cg_stream) = rpc
            .handle(
                methods::WATCH_CHAT_CONTROL_GRANTS,
                serde_json::json!({ "chatId": "parent-chat" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatControlGrants stream");
        };
        let init_cg: cielon_proto::ControlGrantsFeedSnapshot =
            serde_json::from_value(cg_stream.next().await.unwrap()).unwrap();
        assert_eq!(init_cg.state, cielon_proto::SubscriptionState::Ready);
        assert!(init_cg.supports_control_grants);
        assert!(init_cg.grants.is_empty());

        let created_cg = rpc
            .handle(
                methods::REQUEST_CHAT_CONTROL,
                serde_json::json!({
                    "chatId": "parent-chat",
                    "scope": "one_turn",
                    "reason": "Run targeted regression test",
                    "clientRequestId": "req-cg-1"
                }),
            )
            .await
            .unwrap();
        let RpcReply::Value(created_cg_val) = created_cg else {
            panic!("expected value");
        };
        let cg_id = created_cg_val["grant"]["id"].as_str().unwrap().to_string();
        let after_req_cg: cielon_proto::ControlGrantsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), cg_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(after_req_cg.grants.len(), 1);
        assert_eq!(
            after_req_cg.grants[0].status,
            cielon_proto::ControlGrantStatus::Pending
        );

        let missing_confirm = rpc
            .handle(
                methods::UPDATE_CHAT_CONTROL_GRANT,
                serde_json::json!({
                    "chatId": "parent-chat",
                    "grantId": cg_id,
                    "action": "approve"
                }),
            )
            .await;
        assert!(missing_confirm.is_err());

        rpc.handle(
            methods::UPDATE_CHAT_CONTROL_GRANT,
            serde_json::json!({
                "chatId": "parent-chat",
                "grantId": cg_id,
                "action": "approve",
                "confirmLocalDriver": true
            }),
        )
        .await
        .unwrap();
        let after_approve_cg: cielon_proto::ControlGrantsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), cg_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            after_approve_cg.grants[0].status,
            cielon_proto::ControlGrantStatus::Approved
        );

        rpc.handle(
            methods::UPDATE_CHAT_CONTROL_GRANT,
            serde_json::json!({
                "chatId": "parent-chat",
                "grantId": cg_id,
                "action": "revoke"
            }),
        )
        .await
        .unwrap();
        let after_revoke_cg: cielon_proto::ControlGrantsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), cg_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            after_revoke_cg.grants[0].status,
            cielon_proto::ControlGrantStatus::Revoked
        );
        drop(cg_stream);

        // SetChatPresence + WatchChatPresence
        rpc.handle(
            methods::SET_CHAT_PRESENCE,
            serde_json::json!({ "chatId": "parent-chat", "state": "viewing" }),
        )
        .await
        .unwrap();
        let RpcReply::Stream(mut pres_stream) = rpc
            .handle(
                methods::WATCH_CHAT_PRESENCE,
                serde_json::json!({ "chatId": "parent-chat" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatPresence stream");
        };
        let pres_init = pres_stream.next().await.unwrap();
        let pres_snap: cielon_proto::PresenceFeedSnapshot =
            serde_json::from_value(pres_init).unwrap();
        assert_eq!(pres_snap.chat_id, "parent-chat");
        assert!(pres_snap.presence.is_empty());
        assert!(matches!(
            pres_snap.state,
            cielon_proto::SubscriptionState::Loading
                | cielon_proto::SubscriptionState::Disconnected
        ));
        drop(pres_stream);

        // CreateChat with parentChatId + RegisterDelegatedTask + ForkSideChat register children
        rpc.handle(
            methods::MUTATE,
            serde_json::json!({
                "op": "createChat",
                "chatId": "child-delegated",
                "deviceId": local_dev,
                "parentChatId": "parent-chat"
            }),
        )
        .await
        .unwrap();
        rpc.handle(
            methods::REGISTER_DELEGATED_TASK,
            serde_json::json!({
                "chatId": "parent-chat",
                "childChatId": "child-delegated",
                "messageId": "m-1",
                "title": "Subtask"
            }),
        )
        .await
        .unwrap();
        let parent_handle = core.doc_host.open("parent-chat").unwrap();
        parent_handle
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: "m-done".into(),
                role: cielon_doc::MessageRole::Assistant,
                parts: vec![cielon_doc::MessagePart::Text {
                    id: "p-1".into(),
                    text: "done".into(),
                }],
                created_at: 100,
                device_id: local_dev.clone(),
                status: Some(cielon_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            })
            .unwrap();
        rpc.handle(
            methods::FORK_SIDE_CHAT,
            serde_json::json!({
                "chatId": "child-forked",
                "sourceChatId": "parent-chat"
            }),
        )
        .await
        .unwrap();

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if recorded_children.lock().unwrap().len() >= 3 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child delegations and fork trigger POST /org/org-1/shares/children");

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn non_owner_local_share_blocks_device_room_forward_without_dialing() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(crate::HarnessRegistry::new()),
            cielon_proto::HarnessId::Codex,
            None,
        )
        .unwrap();
        let local_dev = core.device_id.clone();
        core.org_sync.seed_shares_for_test(vec![
            cielon_proto::ShareSummary {
                chat_id: "shared-local".into(),
                root_chat_id: "shared-local".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-owner".into(),
                host_device_id: "win-local-host".into(),
                host_kind: cielon_proto::SessionHostKind::Local,
                space_id: None,
                repo_id: None,
                github_repo: None,
                branch: None,
                title: "Local Shared".into(),
                org_role: cielon_proto::OrgShareRole::None,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: true,
                frozen: false,
                archived: false,
                acl_version: 2,
                updated_at: 100,
                role: cielon_proto::ShareRole::Driver,
                members: Vec::new(),
                supports_control_grants: true,
                owner_driven_reason: None,
            },
            cielon_proto::ShareSummary {
                chat_id: "shared-cloud".into(),
                root_chat_id: "shared-cloud".into(),
                org_id: "org-1".into(),
                owner_user_id: "u-owner".into(),
                host_device_id: "cloud-host-1".into(),
                host_kind: cielon_proto::SessionHostKind::PersonalCloud,
                space_id: None,
                repo_id: None,
                github_repo: None,
                branch: None,
                title: "Cloud Shared".into(),
                org_role: cielon_proto::OrgShareRole::None,
                local_terminal_opt_in: false,
                local_write_opt_in: false,
                owner_only_approvals: false,
                frozen: false,
                archived: false,
                acl_version: 2,
                updated_at: 100,
                role: cielon_proto::ShareRole::Driver,
                members: Vec::new(),
                supports_control_grants: true,
                owner_driven_reason: None,
            },
        ]);

        let rpc = core.rpc_service();
        assert!(rpc.is_blocked_local_share_target("win-local-host", Some("shared-local")));
        assert!(rpc.is_blocked_local_share_target("win-local-host", None));
        assert!(!rpc.is_blocked_local_share_target("cloud-host-1", Some("shared-cloud")));
        assert!(!rpc.is_blocked_local_share_target("cloud-host-1", None));
        assert!(!rpc.is_blocked_local_share_target(&local_dev, None));

        // forward_for_chat fails immediately with PermissionDenied even before
        // checking offline peer links.
        let denied = rpc
            .forward_for_chat(
                "win-local-host",
                Some("shared-local"),
                methods::WATCH_BACKGROUND_COMMANDS,
                serde_json::json!({ "chatId": "shared-local" }),
            )
            .await;
        assert!(matches!(denied, Err(RpcError::PermissionDenied(_))));

        // Cloud share is NOT permission-denied (reaches offline link check instead).
        let cloud_res = rpc
            .forward_for_chat(
                "cloud-host-1",
                Some("shared-cloud"),
                methods::WATCH_BACKGROUND_COMMANDS,
                serde_json::json!({ "chatId": "shared-cloud" }),
            )
            .await;
        assert!(matches!(cloud_res, Err(RpcError::Failed(_))));

        core.shutdown().await;
    }

    #[tokio::test]
    async fn watch_chat_control_grants_skips_fetch_for_unshared_chat_and_reacts_on_share() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let grant_fetches = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fetches_seen = grant_fetches.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let fetches_seen = fetches_seen.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.contains("/control-grants") {
                        fetches_seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    let resp = "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: 23\r\nConnection: close\r\n\r\n{\"error\":\"forbidden\"}";
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-host")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble(
            temp.path(),
            std::sync::Arc::new(crate::default_registry()),
            HarnessId::Mock,
            Some(edge),
        )
        .unwrap();
        let local_dev = core.device_id.clone();
        core.workspace
            .create_chat("private-chat", None, Some(&local_dev), None, None)
            .unwrap();
        core.org_sync.seed_shares_for_test(Vec::new());

        let rpc = core.rpc_service();
        let RpcReply::Stream(mut stream) = rpc
            .handle(
                methods::WATCH_CHAT_CONTROL_GRANTS,
                serde_json::json!({ "chatId": "private-chat" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatControlGrants stream");
        };

        let init: cielon_proto::ControlGrantsFeedSnapshot =
            serde_json::from_value(stream.next().await.unwrap()).unwrap();
        assert_eq!(init.state, cielon_proto::SubscriptionState::Ready);
        assert!(!init.supports_control_grants);
        assert!(init.grants.is_empty());
        assert_eq!(
            grant_fetches.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "unshared chat must not hit /control-grants"
        );

        // Once the chat becomes shared, the stream updates supports_control_grants
        // cleanly, and clears back on unshare.
        core.org_sync.seed_shares_for_test(vec![cielon_proto::ShareSummary {
            chat_id: "private-chat".into(),
            root_chat_id: "private-chat".into(),
            org_id: "org-1".into(),
            owner_user_id: "u1".into(),
            host_device_id: local_dev.clone(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Now Shared".into(),
            org_role: cielon_proto::OrgShareRole::Viewer,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: cielon_proto::ShareRole::Owner,
            members: Vec::new(),
            supports_control_grants: true,
            owner_driven_reason: None,
        }]);
        let shared_snap: cielon_proto::ControlGrantsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(shared_snap.supports_control_grants);

        core.org_sync.seed_shares_for_test(Vec::new());
        let unshared_snap: cielon_proto::ControlGrantsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(2), stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(!unshared_snap.supports_control_grants);
        assert!(unshared_snap.grants.is_empty());

        drop(stream);
        core.shutdown().await;
        server.abort();
    }
}

#[cfg(test)]
mod m3_tests {
    use super::*;
    use std::sync::Arc;
    use cielon_proto::{
        ForkChatResult, OrgShareRole, SessionHostKind, ShareRole, ShareSummary, SharedPeerGrant,
    };
    use cielon_rpc::Caller;

    fn make_share(
        chat_id: &str,
        device_id: &str,
        host_kind: SessionHostKind,
        space_id: Option<&str>,
    ) -> ShareSummary {
        ShareSummary {
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: device_id.into(),
            host_kind,
            space_id: space_id.map(str::to_string),
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Shared session".into(),
            org_role: OrgShareRole::Viewer,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: ShareRole::Owner,
            members: Vec::new(),
            supports_control_grants: false,
            owner_driven_reason: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn open_shared_viewer_receives_replaced_checkpoint_then_live_message() {
        use futures::SinkExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::{Message, protocol::CloseFrame};
        use cielon_sync::chat_frames::{decode, encode, frame_type};

        let id = "remote-viewer";
        let source = cielon_doc::SessionDoc::init(id).unwrap();
        let append = |key: &str| {
            source
                .push_message(&cielon_doc::SessionMessageEntry {
                    id: key.into(),
                    role: cielon_doc::MessageRole::User,
                    parts: vec![MessagePart::Text {
                        id: "text".into(),
                        text: key.into(),
                    }],
                    created_at: 1,
                    device_id: "host".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                    author_user_id: Some("u-owner".into()),
                    author_name: None,
                    human_only: true,
                })
                .unwrap();
        };
        let snapshot = || {
            (
                source.export_snapshot().unwrap(),
                source.doc().oplog_vv().encode(),
            )
        };
        append("old");
        let old = snapshot();
        append("recovered");
        let fresh = snapshot();
        let before = source.doc().oplog_vv();
        append("live");
        let row = source
            .doc()
            .export(loro::ExportMode::updates(&before))
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (advance, stage) = watch::channel(0);
        let server = tokio::spawn(async move {
            let mut peers = tokio::task::JoinSet::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut stage = stage.clone();
                let initial = *stage.borrow() == 0;
                let (checkpoint, frontier) = if initial { old.clone() } else { fresh.clone() };
                let row = row.clone();
                peers.spawn(async move {
                    let mut buf = [0; 8192];
                    loop {
                        let n = socket.peek(&mut buf).await.unwrap_or(0);
                        if n == 0 || n == buf.len() {
                            return;
                        }
                        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                    if !buf.starts_with(b"GET /chat2/remote-viewer/ws") {
                        let n = socket.read(&mut buf).await.unwrap();
                        if buf[..n].starts_with(b"GET /chat2/remote-viewer/checkpoint") {
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                checkpoint.len(),
                            );
                            socket.write_all(header.as_bytes()).await.unwrap();
                            socket.write_all(&checkpoint).await.unwrap();
                        } else {
                            let _ = socket
                                .write_all(
                                    b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                        return;
                    }
                    let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                    while let Some(Ok(Message::Binary(bytes))) = ws.next().await {
                        let frame = decode(&bytes).unwrap();
                        let reply = match frame.kind {
                            frame_type::HELLO => encode(
                                frame_type::STATE,
                                &serde_json::json!({
                                    "role": "viewer", "headSeq": 0, "seqFloor": 0,
                                    "checkpointSize": checkpoint.len(), "checkpointSeq": 0
                                }),
                                &frontier,
                            ),
                            frame_type::ROWS_REQ => {
                                let done = encode(
                                    frame_type::ROWS_DONE,
                                    &serde_json::json!({"headSeq": 0}),
                                    &[],
                                );
                                ws.send(done.into()).await.unwrap();
                                if stage
                                    .wait_for(|n| *n >= if initial { 1 } else { 2 })
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                                if initial {
                                    ws.close(Some(CloseFrame {
                                        code: 1012.into(),
                                        reason: "checkpoint updated".into(),
                                    }))
                                    .await
                                    .unwrap();
                                    return;
                                }
                                encode(
                                    frame_type::ROW,
                                    &serde_json::json!({"seq":1,"batchId":"new","device":"host"}),
                                    &row,
                                )
                            }
                            _ => continue,
                        };
                        ws.send(reply.into()).await.unwrap();
                    }
                });
            }
        });
        let root = tempfile::tempdir().unwrap();
        let edge = crate::EdgeConfig::with_static_token(url, "token")
            .with_device("local")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            Arc::new(crate::default_registry()),
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-peer",
        )
        .unwrap();
        let mut share = make_share(id, "host", SessionHostKind::Local, None);
        share.role = ShareRole::Viewer;
        share.org_role = OrgShareRole::None;
        core.org_sync.seed_shares_for_test(vec![share]);
        let RpcReply::Stream(mut stream) = core
            .rpc_service()
            .handle(
                methods::WATCH_DOC_MESSAGES,
                serde_json::json!({"chatId":id,"partPatches":true,"openingTail":true}),
            )
            .await
            .unwrap()
        else {
            panic!()
        };
        let mut entries = Vec::new();
        for (index, expected) in ["old", "recovered", "live"].iter().enumerate() {
            advance.send(index).unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while entries.len() <= index {
                    let update: cielon_doc::TranscriptUpdate =
                        serde_json::from_value(stream.next().await.unwrap()).unwrap();
                    cielon_doc::apply_transcript_frame(&mut entries, update.frame).unwrap();
                }
            })
            .await
            .unwrap_or_else(|_| panic!("missing {expected}"));
            assert_eq!(entries[index].id, *expected);
            assert!(core.doc_host.is_read_only(id));
        }
        drop(stream);
        core.shutdown().await;
        server.abort();
    }

    fn make_grant(
        chat_id: &str,
        space_id: Option<&str>,
        role: ShareRole,
        host_kind: SessionHostKind,
        allow_file_write: bool,
        allow_terminal: bool,
    ) -> SharedPeerGrant {
        SharedPeerGrant {
            user_id: "u-peer".into(),
            org_id: "org-1".into(),
            chat_id: chat_id.into(),
            root_chat_id: chat_id.into(),
            space_id: space_id.map(str::to_string),
            role,
            host_kind,
            allow_file_write,
            allow_terminal,
            owner_only_approvals: true,
            control_grant_id: None,
            expires_at: None,
            host_device_id: None,
        }
    }

    async fn call_as_peer(
        rpc: &EngineRpc,
        grant: &SharedPeerGrant,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcReply, RpcError> {
        let caller = Caller::Peer {
            device: Some("peer-device".into()),
            grant: Some(grant.clone()),
        };
        cielon_rpc::with_caller(caller, rpc.handle(method, params)).await
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn shared_peer_gate_jails_workspace_terminals_git_gitignore_and_previews() {
        let state_dir = tempfile::tempdir().unwrap();
        let space_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let checkout = space_dir.path().to_path_buf();

        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        std::fs::write(checkout.join(".git/config"), "[core]\n\trepositoryformatversion = 0\n")
            .unwrap();
        std::fs::write(checkout.join(".gitignore"), ".env\nignored_dir/\n").unwrap();
        std::fs::write(checkout.join(".env"), "API_KEY=super-secret\n").unwrap();
        std::fs::create_dir_all(checkout.join("ignored_dir")).unwrap();
        std::fs::write(checkout.join("ignored_dir/data.txt"), "secret-ignored\n").unwrap();
        std::fs::create_dir_all(checkout.join("src")).unwrap();
        std::fs::write(checkout.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(outside_dir.path().join("secret.txt"), "outside\n").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                outside_dir.path().join("secret.txt"),
                checkout.join("escape_link"),
            )
            .unwrap();
            std::os::unix::fs::symlink(outside_dir.path(), checkout.join("escape_dir")).unwrap();
        }

        std::fs::write(state_dir.path().join("device-id"), "org-cloud-test").unwrap();
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            state_dir.path(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let local_dev = core.device_id.clone();

        core.workspace
            .create_space(
                "sp-1",
                &local_dev,
                checkout.to_str().unwrap(),
                Some("Shared".into()),
                true,
            )
            .unwrap();
        core.workspace
            .create_chat(
                "chat-shared",
                Some("sp-1"),
                Some(&local_dev),
                None,
                Some(checkout.to_string_lossy().into_owned()),
            )
            .unwrap();
        core.workspace
            .create_chat_with_parent(
                "chat-child",
                Some("sp-1"),
                Some(&local_dev),
                None,
                Some(checkout.to_string_lossy().into_owned()),
                Some("chat-shared".into()),
            )
            .unwrap();
        core.workspace
            .create_chat(
                "chat-private",
                None,
                Some(&local_dev),
                None,
                Some(outside_dir.path().to_string_lossy().into_owned()),
            )
            .unwrap();

        core.org_sync.seed_shares_for_test(vec![make_share(
            "chat-shared",
            &local_dev,
            SessionHostKind::Local,
            Some("sp-1"),
        )]);

        let canon_checkout = std::fs::canonicalize(&checkout).unwrap();
        core.previews
            .catalog()
            .replace_local(vec![
                (
                    canon_checkout.clone(),
                    cielon_preview::discovery::Listener {
                        pid: 1001,
                        parent: 1,
                        cwd: canon_checkout.clone(),
                        args: vec!["node".into(), "shared.js".into()],
                        started_at: 1,
                        address: "127.0.0.1:4101".parse().unwrap(),
                        zeron_owned: true,
                        origin: None,
                        chat_id: Some("chat-shared".into()),
                        signing_in: false,
                        test_run: false,
                    },
                ),
                (
                    canon_checkout.clone(),
                    cielon_preview::discovery::Listener {
                        pid: 1002,
                        parent: 1,
                        cwd: canon_checkout.clone(),
                        args: vec!["node".into(), "private.js".into()],
                        started_at: 2,
                        address: "127.0.0.1:4102".parse().unwrap(),
                        zeron_owned: true,
                        origin: None,
                        chat_id: Some("chat-private".into()),
                        signing_in: false,
                        test_run: false,
                    },
                ),
            ])
            .unwrap();

        let rpc = core.rpc_service();
        struct TermShutdownGuard(crate::terminals::Terminals);
        impl Drop for TermShutdownGuard {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _term_guard = TermShutdownGuard(core.terminals.clone());

        // Host opens a terminal in unrelated private chat to test peer terminal isolation.
        let priv_term_id = match rpc
            .handle(
                methods::OPEN_TERMINAL,
                serde_json::json!({
                    "chatId": "chat-private",
                    "cols": 80,
                    "rows": 24,
                    "cwd": outside_dir.path().to_string_lossy(),
                }),
            )
            .await
            .unwrap()
        {
            RpcReply::Value(v) => v["id"].as_str().unwrap().to_string(),
            _ => panic!("expected OpenTerminal value"),
        };

        // 1. Viewer grant cannot invoke host workspace/queue RPCs, but liveness passes.
        let viewer_grant = make_grant(
            "chat-shared",
            Some("sp-1"),
            ShareRole::Viewer,
            SessionHostKind::Local,
            false,
            false,
        );
        assert!(
            call_as_peer(&rpc, &viewer_grant, methods::ENGINE_READY, serde_json::json!({}))
                .await
                .is_ok()
        );
        assert!(matches!(
            call_as_peer(
                &rpc,
                &viewer_grant,
                methods::READ_WORKSPACE_FILE,
                serde_json::json!({ "chatId": "chat-shared", "path": "src/main.rs" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // 2. Local driver grant without write/terminal.
        let local_driver = make_grant(
            "chat-shared",
            Some("sp-1"),
            ShareRole::Driver,
            SessionHostKind::Local,
            false,
            false,
        );

        // Cross-device forwarding rejected.
        assert!(matches!(
            call_as_peer(
                &rpc,
                &local_driver,
                methods::WATCH_DOC_MESSAGES,
                serde_json::json!({ "chatId": "chat-shared", "targetDeviceId": "other-device" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // Non-allowlisted administrative/local-escape RPCs rejected.
        for (method, params) in [
            (
                methods::FORK_CHAT,
                serde_json::json!({ "sourceChatId": "chat-shared", "target": { "kind": "localSpace", "spaceId": "sp-1" } }),
            ),
            (
                methods::MUTATE,
                serde_json::json!({ "op": "createChat", "chatId": "x", "deviceId": local_dev }),
            ),
            (methods::SEARCH_HOME_FOLDERS, serde_json::json!({ "query": "" })),
            (methods::LIST_REPOS, serde_json::json!({})),
            (methods::INSTALL_PLUGIN, serde_json::json!({ "source": "x" })),
            (
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-shared" }),
            ),
            (methods::LIST_AGENT_ACCOUNTS, serde_json::json!({})),
            (
                methods::UPSERT_MCP_SERVER,
                serde_json::json!({ "name": "x", "command": "echo" }),
            ),
        ] {
            let res = call_as_peer(&rpc, &local_driver, method, params).await;
            assert!(
                matches!(res, Err(RpcError::PermissionDenied(_))),
                "{method} must be rejected by shared_peer_gate"
            );
        }

        // .git, parent traversal, symlink escapes, and .gitignore entries rejected on Local host.
        for forbidden_path in [
            ".git/config",
            "../secret.txt",
            ".env",
            "ignored_dir/data.txt",
            #[cfg(unix)]
            "escape_link",
            #[cfg(unix)]
            "escape_dir/secret.txt",
        ] {
            let res = call_as_peer(
                &rpc,
                &local_driver,
                methods::READ_WORKSPACE_FILE,
                serde_json::json!({ "chatId": "chat-shared", "path": forbidden_path }),
            )
            .await;
            assert!(
                matches!(res, Err(RpcError::PermissionDenied(_))),
                "expected PermissionDenied for {forbidden_path}"
            );
        }

        // Old local opt-ins must never reopen files, terminal, Git or agent control.
        let stale = make_grant(
            "chat-shared",
            Some("sp-1"),
            ShareRole::Driver,
            SessionHostKind::Local,
            true,
            true,
        );
        for method in [
            methods::READ_WORKSPACE_FILE,
            methods::LIST_WORKSPACE_DIRECTORY,
            methods::SEARCH_WORKSPACE_FILES,
            methods::WATCH_WORKSPACE_GIT_STATUS,
            methods::RUN_COMMAND,
            methods::OPEN_TERMINAL,
            methods::QUEUE_COMMAND,
            methods::CREATE_WORKSPACE_ENTRY,
        ] {
            let params = serde_json::json!({ "chatId": "chat-shared", "path": "src/main.rs" });
            assert!(matches!(
                call_as_peer(&rpc, &stale, method, params).await,
                Err(RpcError::PermissionDenied(_))
            ), "{method} allowed with stale local grant");
        }

        let restricted_cloud = make_grant(
            "chat-shared",
            Some("sp-1"),
            ShareRole::Driver,
            SessionHostKind::PersonalCloud,
            false,
            false,
        );
        let RpcReply::Value(file_doc) = call_as_peer(
            &rpc,
            &restricted_cloud,
            methods::READ_WORKSPACE_FILE,
            serde_json::json!({ "chatId": "chat-shared", "path": "src/main.rs" }),
        )
        .await
        .unwrap()
        else {
            panic!("expected file value");
        };
        assert_eq!(file_doc["text"], "fn main() {}\n");
        let checkout_id = file_doc["checkoutId"].as_str().unwrap().to_string();

        // allowFileWrite=false blocks writes, deletes, creates, moves, and discard.
        assert!(matches!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::CREATE_WORKSPACE_ENTRY,
                serde_json::json!({
                    "chatId": "chat-shared",
                    "operationId": "op-1",
                    "expectedCheckoutId": checkout_id,
                    "path": "src/denied.rs",
                    "kind": serde_json::to_value(cielon_proto::WorkspaceEntryKind::File).unwrap(),
                }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::DISCARD_WORKING_TREE,
                serde_json::json!({ "chatId": "chat-shared" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // allowTerminal=false blocks OpenTerminal & RunCommand.
        assert!(matches!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::OPEN_TERMINAL,
                serde_json::json!({ "chatId": "chat-shared", "cols": 80, "rows": 24 }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::RUN_COMMAND,
                serde_json::json!({ "chatId": "chat-shared", "command": "pwd" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // Child chat of shared root allowed; unrelated private chat denied.
        assert!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::WATCH_DOC_MESSAGES,
                serde_json::json!({ "chatId": "chat-child" }),
            )
            .await
            .is_ok()
        );
        assert!(matches!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::WATCH_DOC_MESSAGES,
                serde_json::json!({ "chatId": "chat-private" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::WATCH_CHECKOUT_DIFFS,
                serde_json::json!({ "chatId": "chat-private" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call_as_peer(
                &rpc,
                &restricted_cloud,
                methods::READ_CHAT_IMAGE_CHUNK,
                serde_json::json!({
                    "chatId": "chat-shared",
                    "path": outside_dir.path().join("secret.txt").to_string_lossy(),
                    "offset": 0
                }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // WatchPreviews returns only services with matching chatId (no cwd fallback!).
        let RpcReply::Stream(mut prev_stream) = call_as_peer(
            &rpc,
            &restricted_cloud,
            methods::WATCH_PREVIEWS,
            serde_json::json!({ "chatId": "chat-shared" }),
        )
        .await
        .unwrap()
        else {
            panic!("expected WatchPreviews stream");
        };
        let preview_snap = prev_stream.next().await.unwrap();
        let services = preview_snap["services"].as_array().unwrap();
        assert_eq!(services.len(), 1);
        assert_eq!(services[0]["chatId"], "chat-shared");
        drop(prev_stream);

        // 3. Cloud sandbox driver with write & terminal permissions:
        //    .gitignore (.env) is readable on Cloud, while .git & symlinks stay blocked,
        //    file creation works inside checkout, and private terminal stays isolated.
        let cloud_driver = make_grant(
            "chat-shared",
            Some("sp-1"),
            ShareRole::Driver,
            SessionHostKind::OrgCloud,
            true,
            true,
        );
        let RpcReply::Value(env_doc) = call_as_peer(
            &rpc,
            &cloud_driver,
            methods::READ_WORKSPACE_FILE,
            serde_json::json!({ "chatId": "chat-shared", "path": ".env" }),
        )
        .await
        .expect(".env readable on OrgCloud sandbox")
        else {
            panic!("expected .env file");
        };
        assert_eq!(env_doc["text"], "API_KEY=super-secret\n");
        assert!(matches!(
            call_as_peer(
                &rpc,
                &cloud_driver,
                methods::READ_WORKSPACE_FILE,
                serde_json::json!({ "chatId": "chat-shared", "path": ".git/config" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(
            call_as_peer(
                &rpc,
                &cloud_driver,
                methods::CREATE_WORKSPACE_ENTRY,
                serde_json::json!({
                    "chatId": "chat-shared",
                    "operationId": "op-2",
                    "expectedCheckoutId": checkout_id,
                    "path": "src/created_by_driver.rs",
                    "kind": serde_json::to_value(cielon_proto::WorkspaceEntryKind::File).unwrap(),
                }),
            )
            .await
            .is_ok()
        );
        assert!(checkout.join("src/created_by_driver.rs").is_file());
        assert!(matches!(
            call_as_peer(
                &rpc,
                &cloud_driver,
                methods::CREATE_WORKSPACE_ENTRY,
                serde_json::json!({
                    "chatId": "chat-shared",
                    "operationId": "op-git",
                    "expectedCheckoutId": checkout_id,
                    "path": ".git/hooks/pwn",
                    "kind": serde_json::to_value(cielon_proto::WorkspaceEntryKind::File).unwrap(),
                }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        // Terminal & RunCommand belonging to unrelated private chat are refused.
        assert!(matches!(
            call_as_peer(
                &rpc,
                &cloud_driver,
                methods::WRITE_TERMINAL,
                serde_json::json!({ "terminalId": priv_term_id, "data": "ls\n" }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call_as_peer(
                &rpc,
                &cloud_driver,
                methods::CLOSE_TERMINAL,
                serde_json::json!({ "terminalId": priv_term_id }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        assert!(matches!(
            call_as_peer(
                &rpc,
                &cloud_driver,
                methods::OPEN_TERMINAL,
                serde_json::json!({ "chatId": "chat-private", "cols": 80, "rows": 24 }),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));

        let _ = rpc
            .handle(
                methods::CLOSE_TERMINAL,
                serde_json::json!({ "terminalId": priv_term_id }),
            )
            .await;
        core.shutdown().await;
    }

    #[tokio::test]
    async fn local_fork_reports_the_branch_it_actually_uses() {
        let root = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let run_git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .current_dir(repo.path()).args(args).output().unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["-c", "user.name=Test", "-c", "user.email=test@example.com",
            "commit", "--allow-empty", "-m", "initial"]);
        run_git(&["branch", "desired"]);
        let core = crate::EngineCore::assemble_with_identity(
            root.path(), Arc::new(crate::default_registry()), HarnessId::Mock,
            None, "org-1", "user-forker",
        ).unwrap();
        core.workspace.create_space("sp-git", &core.device_id,
            repo.path().to_str().unwrap(), Some("Repo".into()), true).unwrap();
        core.workspace.create_chat("src", Some("sp-git"), Some(&core.device_id), None, None).unwrap();
        let result = core.rpc_service().handle(
            methods::FORK_CHAT,
            serde_json::json!({
                "sourceChatId": "src",
                "target": {"kind":"localSpace", "spaceId":"sp-git", "branch":"desired", "createWorktree":false}
            }),
        ).await;
        let Ok(RpcReply::Value(response)) = result else {
            // Refusing an unsupported target would also prevent a misleading success.
            return;
        };
        let fork: ForkChatResult = serde_json::from_value(response).unwrap();
        let actual = run_git(&["branch", "--show-current"]);
        core.shutdown().await;
        assert_eq!(fork.chat.branch.as_deref(), Some(actual.as_str()));
    }

    #[tokio::test]
    async fn local_fork_omitted_branch_reports_actual_checkout_and_mismatch_errors() {
        let root = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let run_git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .current_dir(repo.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        run_git(&["init", "-b", "main"]);
        run_git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ]);
        run_git(&["branch", "desired"]);
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            Arc::new(crate::default_registry()),
            HarnessId::Mock,
            None,
            "org-1",
            "user-forker",
        )
        .unwrap();
        core.workspace
            .create_space(
                "sp-git",
                &core.device_id,
                repo.path().to_str().unwrap(),
                Some("Repo".into()),
                true,
            )
            .unwrap();
        core.workspace
            .create_chat("src", Some("sp-git"), Some(&core.device_id), None, None)
            .unwrap();
        let rpc = core.rpc_service();

        let Err(err) = rpc
            .handle(
                methods::FORK_CHAT,
                serde_json::json!({
                    "sourceChatId": "src",
                    "target": {
                        "kind": "localSpace",
                        "spaceId": "sp-git",
                        "branch": "desired",
                        "createWorktree": false
                    }
                }),
            )
            .await
        else {
            panic!("expected BadParams for branch mismatch");
        };
        match err {
            RpcError::BadParams(msg) => {
                assert!(msg.contains("currently on branch 'main', not 'desired'"), "{msg}");
            }
            other => panic!("expected BadParams for branch mismatch, got {other:?}"),
        }

        let RpcReply::Value(ok_val) = rpc
            .handle(
                methods::FORK_CHAT,
                serde_json::json!({
                    "sourceChatId": "src",
                    "target": {
                        "kind": "localSpace",
                        "spaceId": "sp-git",
                        "createWorktree": false
                    }
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected ForkChatResult");
        };
        let fork: ForkChatResult = serde_json::from_value(ok_val).unwrap();
        assert_eq!(fork.chat.branch.as_deref(), Some("main"));
        core.shutdown().await;
    }

    #[tokio::test]
    async fn fork_chat_slices_sanitizes_creates_worktree_cloud_and_isolates_share() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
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
                    let header_str = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let req_line = header_str.lines().next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET").to_string();
                    let path_q = parts.next().unwrap_or("/");
                    let path = path_q.split('?').next().unwrap_or("/").to_string();
                    let content_len = header_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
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
                    let body: serde_json::Value =
                        serde_json::from_slice(&raw[header_end..header_end + content_len])
                            .unwrap_or_default();

                    let (status, resp) = if method == "GET" && path == "/vault/org-1/github/repos" {
                        (
                            "200 OK",
                            serde_json::json!({
                                "repos": [{
                                    "fullName": "octocat/hello-world",
                                    "cloneUrl": "https://github.com/octocat/hello-world.git",
                                    "defaultBranch": "main",
                                    "private": false,
                                    "pushedAt": 100
                                }]
                            }),
                        )
                    } else if method == "POST" && path == "/cloud/org-1/sessions" {
                        (
                            "200 OK",
                            serde_json::json!({
                                "chatId": body["chatId"],
                                "deviceId": "cloud-vm-1",
                                "spaceId": body["spaceId"],
                                "repo": "octocat/hello-world",
                                "path": "/workspace/hello-world",
                                "state": "running",
                                "createdAt": 100
                            }),
                        )
                    } else {
                        ("404 Not Found", serde_json::json!({ "error": "not found" }))
                    };
                    let payload = resp.to_string();
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let repo_dir = tempfile::tempdir().unwrap();
        git(repo_dir.path(), &["init", "-b", "main"]);
        git(repo_dir.path(), &["config", "user.email", "test@example.com"]);
        git(repo_dir.path(), &["config", "user.name", "Test"]);
        std::fs::write(repo_dir.path().join("README.md"), "# hi\n").unwrap();
        git(repo_dir.path(), &["add", "README.md"]);
        git(repo_dir.path(), &["commit", "-m", "init"]);

        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("host-dev")
            .with_org(Some("org-1".into()));
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "user-forker",
        )
        .unwrap();
        let local_dev = core.device_id.clone();

        core.workspace
            .create_space(
                "sp-git",
                &local_dev,
                repo_dir.path().to_str().unwrap(),
                Some("GitRepo".into()),
                true,
            )
            .unwrap();
        let mut src_chat = cielon_proto::Chat {
            id: "src-chat".into(),
            device_id: local_dev.clone(),
            title: Some("Auth Debug".into()),
            archived: false,
            cwd: Some(repo_dir.path().to_string_lossy().into_owned()),
            branch: Some("main".into()),
            checkout_id: None,
            source_context: None,
            config: Some(cielon_proto::ChatConfig {
                harness: HarnessId::Mock,
                model: Some("mock-1".into()),
                reasoning: None,
                unrecognized_reasoning: None,
                model_options: Default::default(),
                sandbox: cielon_proto::SandboxLevel::DangerFullAccess,
                unrecognized_sandbox: None,
                access: cielon_proto::AccessMode::FullAccess,
                plan: false,
            }),
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::Utc::now(),
            harness_session_id: Some("provider-sess-old".into()),
            harness_session_cwd: Some(repo_dir.path().to_string_lossy().into_owned()),
            harness_session_harness: Some("mock".into()),
            space_id: Some("sp-git".into()),
            last_seen_at: None,
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            api_usage: None,
            kind: Default::default(),
            navigator: None,
            sleep: None,
        };
        core.workspace.import_chat_row(&src_chat).unwrap();
        core.org_sync.seed_shares_for_test(vec![make_share(
            "src-chat",
            &local_dev,
            SessionHostKind::Local,
            Some("sp-git"),
        )]);

        let src_doc = core.doc_host.open("src-chat").unwrap();
        src_doc
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: "m1".into(),
                role: cielon_doc::MessageRole::User,
                parts: vec![cielon_doc::MessagePart::Text {
                    id: "p1".into(),
                    text: "Investigate token expiry".into(),
                }],
                created_at: 100,
                device_id: local_dev.clone(),
                status: Some(cielon_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                author_user_id: Some("u-alice".into()),
                author_name: Some("Alice".into()),
                human_only: false,
            })
            .unwrap();
        src_doc
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: "m2".into(),
                role: cielon_doc::MessageRole::Assistant,
                parts: vec![
                    cielon_doc::MessagePart::Input {
                        id: "in1".into(),
                        request_id: "req1".into(),
                        questions: vec![cielon_proto::UserInputQuestion {
                            id: "q1".into(),
                            header: "Approve".into(),
                            question: "Proceed?".into(),
                            options: vec!["Yes".into()],
                            multi_select: false,
                            prefill: None,
                            multiline: false,
                            note: None,
                        }],
                        resolved: false,
                        answers: None,
                    },
                    cielon_doc::MessagePart::Tool {
                        id: "t1".into(),
                        call: cielon_proto::ToolCall::ReadFile {
                            path: "src/auth.rs".into(),
                        },
                        is_error: false,
                        resolved: false,
                        output: None,
                        diff: None,
                        output_ref: None,
                        output_bytes: None,
                        diff_ref: None,
                        diff_stats: None,
                        subagent_ref: Some("sub-1".into()),
                        subagent_status: Some(cielon_doc::SubagentStatus::Running),
                        subagent_tail: None,
                        preview_paths: Vec::new(),
                        exit_code: None,
                        output_truncated: false,
                        output_lines: None,
                        review: None,
                        chats: Vec::new(),
                        privacy_suppressed: false,
                        execution_key: None,
                    },
                ],
                created_at: 200,
                device_id: local_dev.clone(),
                status: Some(cielon_doc::MessageStatus::Streaming),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            })
            .unwrap();
        src_doc
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: "m3".into(),
                role: cielon_doc::MessageRole::User,
                parts: vec![cielon_doc::MessagePart::Text {
                    id: "p3".into(),
                    text: "Unrelated follow-up after branch point".into(),
                }],
                created_at: 300,
                device_id: local_dev.clone(),
                status: Some(cielon_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            })
            .unwrap();

        let rpc = core.rpc_service();

        // Missing atMessageId returns BadParams.
        assert!(matches!(
            rpc.handle(
                methods::FORK_CHAT,
                serde_json::json!({
                    "sourceChatId": "src-chat",
                    "atMessageId": "does-not-exist",
                    "target": { "kind": "localSpace", "spaceId": "sp-git" }
                }),
            )
            .await,
            Err(RpcError::BadParams(_))
        ));

        // 1. Slice at m2 into LocalSpace (no worktree).
        let RpcReply::Value(fork_val) = rpc
            .handle(
                methods::FORK_CHAT,
                serde_json::json!({
                    "sourceChatId": "src-chat",
                    "atMessageId": "m2",
                    "target": { "kind": "localSpace", "spaceId": "sp-git", "branch": "main", "createWorktree": false },
                    "title": "My Private Fork"
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected ForkChatResult");
        };
        let fork_res: ForkChatResult = serde_json::from_value(fork_val).unwrap();
        assert_eq!(fork_res.copied_messages, 2);
        assert_eq!(fork_res.forked_from.source_chat_id, "src-chat");
        assert_eq!(fork_res.forked_from.at_message_id.as_deref(), Some("m2"));
        assert_eq!(fork_res.chat.title.as_deref(), Some("My Private Fork"));
        assert!(fork_res.chat.harness_session_id.is_none());
        assert!(fork_res.chat.parent_chat_id.is_none());
        assert!(core.org_sync.share_for(&fork_res.chat_id).is_none());

        let forked_doc = core.doc_host.open(&fork_res.chat_id).unwrap();
        assert_eq!(forked_doc.doc().forked_from(), Some(fork_res.forked_from.clone()));
        let summary = forked_doc.doc().fork_handoff_summary().unwrap();
        assert!(summary.contains("Investigate token expiry"));
        assert!(summary.contains("Alice"));
        assert!(!summary.contains("Unrelated follow-up"));

        let copied = forked_doc.doc().read_entries().unwrap();
        assert_eq!(copied.len(), 3); // m1, m2, plus Fork divider
        assert_eq!(copied[0].author_user_id.as_deref(), Some("u-alice"));
        assert_eq!(copied[0].author_name.as_deref(), Some("Alice"));
        assert_eq!(copied[1].status, Some(cielon_doc::MessageStatus::Aborted));
        assert!(matches!(
            &copied[1].parts[0],
            cielon_doc::MessagePart::Input { resolved: true, answers: Some(ans), .. } if ans.is_empty()
        ));
        assert!(matches!(
            &copied[1].parts[1],
            cielon_doc::MessagePart::Tool { subagent_status: Some(cielon_doc::SubagentStatus::Failed), .. }
        ));
        assert!(matches!(
            copied[2].parts.first(),
            Some(cielon_doc::MessagePart::Fork { source_chat_id, .. }) if source_chat_id == "src-chat"
        ));

        // WatchDocMessages surfaces persisted forkedFrom provenance to desktop sessions.
        let RpcReply::Stream(mut doc_stream) = rpc
            .handle(
                methods::WATCH_DOC_MESSAGES,
                serde_json::json!({ "chatId": fork_res.chat_id }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchDocMessages stream");
        };
        let first_frame = doc_stream.next().await.unwrap();
        assert_eq!(first_frame["forkedFrom"]["sourceChatId"], "src-chat");
        assert_eq!(first_frame["forkedFrom"]["atMessageId"], "m2");
        drop(doc_stream);

        // 2. LocalSpace with create_worktree=true allocates an isolated worktree directory.
        let RpcReply::Value(wt_val) = rpc
            .handle(
                methods::FORK_CHAT,
                serde_json::json!({
                    "sourceChatId": "src-chat",
                    "target": { "kind": "localSpace", "spaceId": "sp-git", "createWorktree": true }
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected worktree ForkChatResult");
        };
        let wt_res: ForkChatResult = serde_json::from_value(wt_val).unwrap();
        assert_eq!(wt_res.copied_messages, 3);
        let wt_cwd = wt_res.chat.cwd.as_deref().unwrap();
        assert_ne!(wt_cwd, repo_dir.path().to_str().unwrap());
        assert!(std::path::Path::new(wt_cwd).is_dir());
        assert!(
            wt_res
                .chat
                .branch
                .as_deref()
                .is_some_and(|b| b.starts_with("cielon/"))
        );
        let _ = std::fs::remove_dir_all(wt_cwd);
        let _ = std::process::Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(repo_dir.path())
            .output();

        // 3. Cloud target creates a private unshared cloud chat against edge /cloud/sessions.
        src_chat.title = Some("Cloud Seed".into());
        let RpcReply::Value(cloud_val) = rpc
            .handle(
                methods::FORK_CHAT,
                serde_json::json!({
                    "sourceChatId": "src-chat",
                    "target": {
                        "kind": "cloud",
                        "repoUrl": "https://github.com/octocat/hello-world",
                        "branch": "feature-cloud"
                    }
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Cloud ForkChatResult");
        };
        let cloud_res: ForkChatResult = serde_json::from_value(cloud_val).unwrap();
        assert_eq!(cloud_res.chat.device_id, "cloud-vm-1");
        assert_eq!(
            cloud_res.chat.cwd.as_deref(),
            Some("/workspace/hello-world")
        );
        assert_eq!(cloud_res.chat.branch.as_deref(), Some("feature-cloud"));
        assert!(cloud_res.chat.harness_session_id.is_none());
        assert!(cloud_res.chat.parent_chat_id.is_none());
        assert!(core.org_sync.share_for(&cloud_res.chat_id).is_none());

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn watch_chat_comments_preserves_errors_and_converges_on_reconnect_via_rev_seq() {
        use futures::{SinkExt, StreamExt};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message as WsMessage;
        use cielon_sync::chat_frames::{self as wire, frame_type};

        let http_status_mode = Arc::new(AtomicUsize::new(403)); // 403 -> 503
        let ws_conn_count = Arc::new(AtomicUsize::new(0));
        let seen_after_seqs: Arc<std::sync::Mutex<Vec<u64>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let send_live_edit = Arc::new(tokio::sync::Notify::new());
        let drop_ws1 = Arc::new(tokio::sync::Notify::new());
        let allow_ws2 = Arc::new(AtomicBool::new(false));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let http_mode_srv = http_status_mode.clone();
        let ws_conn_srv = ws_conn_count.clone();
        let seen_after_srv = seen_after_seqs.clone();
        let send_live_edit_srv = send_live_edit.clone();
        let drop_ws1_srv = drop_ws1.clone();
        let allow_ws2_srv = allow_ws2.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let http_mode_srv = http_mode_srv.clone();
                let ws_conn_srv = ws_conn_srv.clone();
                let seen_after_srv = seen_after_srv.clone();
                let send_live_edit_srv = send_live_edit_srv.clone();
                let drop_ws1_srv = drop_ws1_srv.clone();
                let allow_ws2_srv = allow_ws2_srv.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 1024];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]);
                    if head.contains("Upgrade: websocket") || head.contains("upgrade: websocket") {
                        let path = head
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("");
                        let mode = http_mode_srv.load(Ordering::SeqCst);
                        if !path.starts_with("/chat2/c-conv/ws") || mode == 403 {
                            let _ = tokio_tungstenite::accept_hdr_async(
                                stream,
                                |_req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                                 _resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                                    Err(tokio_tungstenite::tungstenite::handshake::server::Response::builder()
                                        .status(tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN)
                                        .body(Some("forbidden".into()))
                                        .unwrap())
                                },
                            )
                            .await;
                            return;
                        }
                        let idx = ws_conn_srv.fetch_add(1, Ordering::SeqCst) + 1;
                        if idx >= 2 && !allow_ws2_srv.load(Ordering::SeqCst) {
                            let _ = tokio_tungstenite::accept_hdr_async(
                                stream,
                                |_req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                                 _resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                                    Err(tokio_tungstenite::tungstenite::handshake::server::Response::builder()
                                        .status(tokio_tungstenite::tungstenite::http::StatusCode::BAD_GATEWAY)
                                        .body(Some("down".into()))
                                        .unwrap())
                                },
                            )
                            .await;
                            return;
                        }
                        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                        let _hello = ws.next().await;
                        ws.send(WsMessage::Binary(wire::encode(
                            frame_type::STATE,
                            &serde_json::json!({
                                "headSeq": 0, "seqFloor": 0, "checkpointSeq": 0, "checkpointSize": 0
                            }),
                            &[],
                        )))
                        .await
                        .unwrap();

                        let mut sent_c1 = false;
                        let mut sent_edit = false;
                        loop {
                            tokio::select! {
                                inbound = ws.next() => {
                                    let Some(Ok(msg)) = inbound else {
                                        break;
                                    };
                                    let WsMessage::Binary(bytes) = msg else {
                                        continue;
                                    };
                                    let Some(frame) = wire::decode(&bytes) else {
                                        continue;
                                    };
                                    if frame.kind == frame_type::ROWS_REQ {
                                        let _ = ws
                                            .send(WsMessage::Binary(wire::encode(
                                                frame_type::ROWS_DONE,
                                                &serde_json::json!({ "headSeq": 0 }),
                                                &[],
                                            )))
                                            .await;
                                        continue;
                                    }
                                    if frame.kind == frame_type::PROBE {
                                        let _ = ws
                                            .send(WsMessage::Binary(wire::encode(
                                                frame_type::PROBE_OK,
                                                &serde_json::json!({ "headSeq": 0 }),
                                                &[],
                                            )))
                                            .await;
                                        continue;
                                    }
                                    if frame.kind == frame_type::COMMENTS_SYNC {
                                        let after = frame.header["afterSeq"].as_u64().unwrap_or(0);
                                        seen_after_srv.lock().unwrap().push(after);
                                        if after == 0 {
                                            let c1 = cielon_proto::SessionComment {
                                                seq: 1,
                                                rev_seq: None,
                                                id: "c1".into(),
                                                chat_id: "c-conv".into(),
                                                author_user_id: "u1".into(),
                                                body: "initial".into(),
                                                reply_to_message_id: None,
                                                mentions: vec![],
                                                created_at: 100,
                                                edited_at: None,
                                                deleted_at: None,
                                                ..Default::default()
                                            };
                                            sent_c1 = true;
                                            ws.send(WsMessage::Binary(wire::encode(
                                                frame_type::COMMENTS_SYNC,
                                                &serde_json::json!({ "headSeq": 1, "afterSeq": 0, "count": 1 }),
                                                &serde_json::to_vec(&serde_json::json!({
                                                    "comments": [c1],
                                                    "headSeq": 1
                                                }))
                                                .unwrap(),
                                            )))
                                            .await
                                            .unwrap();
                                        } else {
                                            let c1_deleted = cielon_proto::SessionComment {
                                                seq: 1,
                                                rev_seq: Some(3),
                                                id: "c1".into(),
                                                chat_id: "c-conv".into(),
                                                author_user_id: "u1".into(),
                                                body: String::new(),
                                                reply_to_message_id: None,
                                                mentions: vec![],
                                                created_at: 100,
                                                edited_at: Some(200),
                                                deleted_at: Some(300),
                                                ..Default::default()
                                            };
                                            let c2 = cielon_proto::SessionComment {
                                                seq: 4,
                                                rev_seq: None,
                                                id: "c2".into(),
                                                chat_id: "c-conv".into(),
                                                author_user_id: "u2".into(),
                                                body: "after reconnect".into(),
                                                reply_to_message_id: None,
                                                mentions: vec![],
                                                created_at: 400,
                                                edited_at: None,
                                                deleted_at: None,
                                                ..Default::default()
                                            };
                                            ws.send(WsMessage::Binary(wire::encode(
                                                frame_type::COMMENTS_SYNC,
                                                &serde_json::json!({ "headSeq": 4, "afterSeq": after, "count": 2 }),
                                                &serde_json::to_vec(&serde_json::json!({
                                                    "comments": [c1_deleted, c2],
                                                    "headSeq": 4
                                                }))
                                                .unwrap(),
                                            )))
                                            .await
                                            .unwrap();
                                        }
                                    }
                                }
                                _ = send_live_edit_srv.notified(), if sent_c1 && !sent_edit => {
                                    let c1_edited = cielon_proto::SessionComment {
                                        seq: 1,
                                        rev_seq: Some(2),
                                        id: "c1".into(),
                                        chat_id: "c-conv".into(),
                                        author_user_id: "u1".into(),
                                        body: "edited-live".into(),
                                        reply_to_message_id: None,
                                        mentions: vec![],
                                        created_at: 100,
                                        edited_at: Some(200),
                                        deleted_at: None,
                                        ..Default::default()
                                    };
                                    sent_edit = true;
                                    ws.send(WsMessage::Binary(wire::encode(
                                        frame_type::COMMENT_EVENT,
                                        &serde_json::json!({ "op": "edit", "seq": 1, "id": "c1" }),
                                        &serde_json::to_vec(&serde_json::json!({
                                            "op": "edit",
                                            "comment": c1_edited
                                        }))
                                        .unwrap(),
                                    )))
                                    .await
                                    .unwrap();
                                }
                                _ = drop_ws1_srv.notified(), if sent_edit => {
                                    drop(ws);
                                    return;
                                }
                            }
                        }
                        return;
                    }

                    // HTTP request
                    let mut s = stream;
                    let mut buf = [0u8; 2048];
                    let _ = s.read(&mut buf).await;
                    let mode = http_mode_srv.load(Ordering::SeqCst);
                    let (status, body) = if mode == 403 {
                        ("403 Forbidden", r#"{"error":"forbidden"}"#)
                    } else {
                        ("500 Internal Server Error", r#"{"error":"unavailable"}"#)
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::default_registry());
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("local-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
        )
        .unwrap();
        let local_dev = core.device_id.clone();
        core.workspace
            .create_chat("c-forbidden", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace.set_chat_room_gen("c-forbidden", 2).unwrap();
        core.workspace
            .create_chat("c-conv", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace.set_chat_room_gen("c-conv", 2).unwrap();
        let rpc = core.rpc_service();

        // 1. 403 error on initial fetch_comments -> Failed (never Ready!), preserving cached comment.
        let forbidden_handle = core.doc_host.open("c-forbidden").unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if forbidden_handle.subscribe_chat2_events().is_some()
                    && forbidden_handle.chat2_connection_state().0
                        == cielon_proto::SubscriptionState::Failed
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("c-forbidden chat2 attaches and hits 403");
        forbidden_handle.chat2_merge_comments(
            1,
            vec![cielon_proto::SessionComment {
                seq: 1,
                rev_seq: None,
                id: "c-cached".into(),
                chat_id: "c-forbidden".into(),
                author_user_id: "u1".into(),
                body: "cached before 403".into(),
                reply_to_message_id: None,
                mentions: vec![],
                created_at: 50,
                edited_at: None,
                deleted_at: None,
                ..Default::default()
            }],
        );
        let RpcReply::Stream(mut forbidden_stream) = rpc
            .handle(
                methods::WATCH_CHAT_COMMENTS,
                serde_json::json!({ "chatId": "c-forbidden" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatComments stream");
        };
        let forbidden_init: cielon_proto::CommentsFeedSnapshot =
            serde_json::from_value(forbidden_stream.next().await.unwrap()).unwrap();
        assert_eq!(forbidden_init.state, cielon_proto::SubscriptionState::Failed);
        assert!(forbidden_init.error.is_some());
        assert_eq!(forbidden_init.comments.len(), 1);
        assert_eq!(forbidden_init.comments[0].id, "c-cached");
        drop(forbidden_stream);
        drop(forbidden_handle);

        // 2. Switch to 500 -> initial fetch_comments fails as Disconnected (synced = false),
        //    then WS connects (afterSeq=0) -> Ready -> live edit (revSeq=2) -> WS drop (Disconnected,
        //    cache preserved) -> reconnect (afterSeq=2!) -> Ready with deleted c1 & new c2.
        http_status_mode.store(500, Ordering::SeqCst);
        let RpcReply::Stream(mut conv_stream) = rpc
            .handle(
                methods::WATCH_CHAT_COMMENTS,
                serde_json::json!({ "chatId": "c-conv" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatComments stream");
        };
        let s0: cielon_proto::CommentsFeedSnapshot =
            serde_json::from_value(conv_stream.next().await.unwrap()).unwrap();
        assert_eq!(s0.state, cielon_proto::SubscriptionState::Disconnected);
        assert!(s0.error.is_some());
        assert!(s0.comments.is_empty());

        let s1: cielon_proto::CommentsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(3), conv_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(s1.state, cielon_proto::SubscriptionState::Ready);
        assert_eq!(s1.comments.len(), 1);
        assert_eq!(s1.comments[0].body, "initial");
        assert_eq!(*seen_after_seqs.lock().unwrap(), vec![0]);

        send_live_edit.notify_one();
        let s2: cielon_proto::CommentsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(3), conv_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(s2.state, cielon_proto::SubscriptionState::Ready);
        assert_eq!(s2.comments[0].body, "edited-live");
        assert_eq!(s2.comments[0].rev_seq, Some(2));

        drop_ws1.notify_one();
        let s3: cielon_proto::CommentsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(3), conv_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(s3.state, cielon_proto::SubscriptionState::Disconnected);
        assert_eq!(s3.comments.len(), 1, "cached comment preserved while disconnected");
        assert_eq!(s3.comments[0].body, "edited-live");

        allow_ws2.store(true, Ordering::SeqCst);
        let s4: cielon_proto::CommentsFeedSnapshot = serde_json::from_value(
            tokio::time::timeout(Duration::from_secs(3), conv_stream.next())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(s4.state, cielon_proto::SubscriptionState::Ready);
        assert_eq!(s4.comments.len(), 2);
        assert_eq!(s4.comments[0].id, "c1");
        assert_eq!(s4.comments[0].rev_seq, Some(3));
        assert_eq!(s4.comments[0].deleted_at, Some(300));
        assert_eq!(s4.comments[1].id, "c2");
        assert_eq!(s4.comments[1].seq, 4);
        assert_eq!(*seen_after_seqs.lock().unwrap(), vec![0, 2]);

        drop(conv_stream);
        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn watch_chat_comments_local_write_does_not_mark_failed_stream_ready() {
        use futures::StreamExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    let header_end = loop {
                        let n = s.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]);
                    let first = head.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let (status, body) = if method == "POST" && path == "/chat2/c-fail/comments" {
                        (
                            "200 OK",
                            serde_json::json!({
                                "comment": {
                                    "seq": 9,
                                    "id": "c-local",
                                    "chatId": "c-fail",
                                    "authorUserId": "u1",
                                    "body": "local optimistic note",
                                    "mentions": [],
                                    "createdAt": 900
                                }
                            })
                            .to_string(),
                        )
                    } else {
                        ("403 Forbidden", r#"{"error":"forbidden"}"#.to_string())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::default_registry());
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("local-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble(
            root.path(),
            registry,
            HarnessId::Mock,
            Some(edge),
        )
        .unwrap();
        let local_dev = core.device_id.clone();
        core.workspace
            .create_chat("c-fail", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace.set_chat_room_gen("c-fail", 2).unwrap();
        let rpc = core.rpc_service();

        let RpcReply::Stream(mut stream) = rpc
            .handle(
                methods::WATCH_CHAT_COMMENTS,
                serde_json::json!({ "chatId": "c-fail" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatComments stream");
        };
        let init: cielon_proto::CommentsFeedSnapshot =
            serde_json::from_value(stream.next().await.unwrap()).unwrap();
        assert_eq!(init.state, cielon_proto::SubscriptionState::Failed);
        assert!(init.comments.is_empty());

        rpc.handle(
            methods::POST_CHAT_COMMENT,
            serde_json::json!({ "chatId": "c-fail", "body": "local optimistic note" }),
        )
        .await
        .unwrap();

        // The WebSocket rejection can update the initial HTTP error before the local
        // comment arrives. Every snapshot must stay failed, including the local echo.
        let after_local = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snapshot: cielon_proto::CommentsFeedSnapshot =
                    serde_json::from_value(stream.next().await.unwrap()).unwrap();
                assert_eq!(snapshot.state, cielon_proto::SubscriptionState::Failed);
                assert!(snapshot.error.is_some());
                if !snapshot.comments.is_empty() {
                    break snapshot;
                }
            }
        })
        .await
        .expect("local comment did not arrive on the failed stream");
        assert_eq!(after_local.comments.len(), 1);
        assert_eq!(after_local.comments[0].id, "c-local");

        drop(stream);
        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn watch_chat_presence_streams_connection_states_and_presence_members() {
        use futures::{SinkExt, StreamExt};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::Message as WsMessage;
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
        use cielon_sync::chat_frames::{self as wire, frame_type};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_attempt = Arc::new(AtomicUsize::new(0));
        let ws_attempt_srv = ws_attempt.clone();
        let drop_ws1 = Arc::new(tokio::sync::Notify::new());
        let drop_ws1_srv = drop_ws1.clone();
        let revoke_ws2 = Arc::new(tokio::sync::Notify::new());
        let revoke_ws2_srv = revoke_ws2.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let ws_attempt_srv = ws_attempt_srv.clone();
                let drop_ws1_srv = drop_ws1_srv.clone();
                let revoke_ws2_srv = revoke_ws2_srv.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 1024];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]);
                    if !head.contains("Upgrade: websocket") && !head.contains("upgrade: websocket") {
                        let mut s = stream;
                        let mut buf = [0u8; 512];
                        let _ = s.read(&mut buf).await;
                        let _ = s
                            .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("");
                    if !path.starts_with("/chat2/c-pres/ws") {
                        let _ = tokio_tungstenite::accept_hdr_async(
                            stream,
                            |_req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                             _resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                                Err(tokio_tungstenite::tungstenite::handshake::server::Response::builder()
                                    .status(tokio_tungstenite::tungstenite::http::StatusCode::FORBIDDEN)
                                    .body(Some("forbidden".into()))
                                    .unwrap())
                            },
                        )
                        .await;
                        return;
                    }
                    let idx = ws_attempt_srv.fetch_add(1, Ordering::SeqCst) + 1;
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let _hello = ws.next().await;
                    ws.send(WsMessage::Binary(wire::encode(
                        frame_type::STATE,
                        &serde_json::json!({
                            "headSeq": 0, "seqFloor": 0, "checkpointSeq": 0, "checkpointSize": 0
                        }),
                        &[],
                    )))
                    .await
                    .unwrap();
                    if idx == 1 {
                        ws.send(WsMessage::Binary(wire::encode(
                            frame_type::PRESENCE,
                            &serde_json::json!({
                                "device": "peer-dev",
                                "at": 1000,
                                "userId": "u-peer",
                                "state": "typing",
                                "role": "driver"
                            }),
                            &[],
                        )))
                        .await
                        .unwrap();
                        loop {
                            tokio::select! {
                                inbound = ws.next() => {
                                    let Some(Ok(WsMessage::Binary(bytes))) = inbound else {
                                        break;
                                    };
                                    if let Some(frame) = wire::decode(&bytes) {
                                        if frame.kind == frame_type::ROWS_REQ {
                                            let _ = ws.send(WsMessage::Binary(wire::encode(
                                                frame_type::ROWS_DONE,
                                                &serde_json::json!({ "headSeq": 0 }),
                                                &[],
                                            ))).await;
                                        } else if frame.kind == frame_type::PROBE {
                                            let _ = ws.send(WsMessage::Binary(wire::encode(
                                                frame_type::PROBE_OK,
                                                &serde_json::json!({ "headSeq": 0 }),
                                                &[],
                                            ))).await;
                                        }
                                    }
                                }
                                _ = drop_ws1_srv.notified() => {
                                    drop(ws);
                                    return;
                                }
                            }
                        }
                    } else {
                        loop {
                            tokio::select! {
                                inbound = ws.next() => {
                                    let Some(Ok(WsMessage::Binary(bytes))) = inbound else {
                                        break;
                                    };
                                    if let Some(frame) = wire::decode(&bytes) {
                                        if frame.kind == frame_type::ROWS_REQ {
                                            let _ = ws.send(WsMessage::Binary(wire::encode(
                                                frame_type::ROWS_DONE,
                                                &serde_json::json!({ "headSeq": 0 }),
                                                &[],
                                            ))).await;
                                        } else if frame.kind == frame_type::PROBE {
                                            let _ = ws.send(WsMessage::Binary(wire::encode(
                                                frame_type::PROBE_OK,
                                                &serde_json::json!({ "headSeq": 0 }),
                                                &[],
                                            ))).await;
                                        }
                                    }
                                }
                                _ = revoke_ws2_srv.notified() => {
                                    let _ = ws.close(Some(CloseFrame {
                                        code: CloseCode::Library(4403),
                                        reason: "access_revoked".into(),
                                    })).await;
                                    let _ = ws.next().await;
                                    return;
                                }
                            }
                        }
                    }
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::default_registry());
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("local-dev")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble(root.path(), registry, HarnessId::Mock, Some(edge))
            .unwrap();
        let local_dev = core.device_id.clone();
        core.workspace
            .create_chat("c-pres", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace.set_chat_room_gen("c-pres", 2).unwrap();
        let rpc = core.rpc_service();

        let RpcReply::Stream(mut stream) = rpc
            .handle(
                methods::WATCH_CHAT_PRESENCE,
                serde_json::json!({ "chatId": "c-pres" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected WatchChatPresence stream");
        };

        let mut saw_loading = false;
        let mut saw_ready_peer = false;
        let mut saw_disconnected = false;
        let mut saw_failed = false;

        tokio::time::timeout(Duration::from_secs(4), async {
            while let Some(val) = stream.next().await {
                let snap: cielon_proto::PresenceFeedSnapshot =
                    serde_json::from_value(val).unwrap();
                assert_eq!(snap.chat_id, "c-pres");
                match snap.state {
                    cielon_proto::SubscriptionState::Loading => {
                        saw_loading = true;
                    }
                    cielon_proto::SubscriptionState::Ready => {
                        if !saw_ready_peer && !snap.presence.is_empty() {
                            assert_eq!(snap.presence[0].user_id, "u-peer");
                            assert_eq!(
                                snap.presence[0].state,
                                cielon_proto::PresenceState::Typing
                            );
                            saw_ready_peer = true;
                            drop_ws1.notify_one();
                        } else if saw_disconnected {
                            revoke_ws2.notify_one();
                        }
                    }
                    cielon_proto::SubscriptionState::Disconnected => {
                        saw_disconnected = true;
                    }
                    cielon_proto::SubscriptionState::Failed => {
                        assert!(snap.error.is_some());
                        saw_failed = true;
                        break;
                    }
                    cielon_proto::SubscriptionState::Unknown => {}
                }
            }
        })
        .await
        .expect("WatchChatPresence observed Ready(peer) -> Disconnected -> Ready -> Failed");

        assert!(saw_loading);
        assert!(saw_ready_peer);
        assert!(saw_disconnected);
        assert!(saw_failed);

        drop(stream);
        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn org_cloud_vault_billing_and_peer_isolation_m4() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use cielon_proto::{
            CloudScope, CloudStatus, ForkChatResult, OrgCloudUsageSummary, SessionHostKind,
            VaultStatus,
        };

        let seen: Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>> =
            Arc::default();
        let seen_srv = seen.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let seen_srv = seen_srv.clone();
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
                    let method = parts.next().unwrap_or("GET").to_string();
                    let path_q = parts.next().unwrap_or("/");
                    let path = path_q.split('?').next().unwrap_or("/").to_string();
                    let content_len = header_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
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
                    let body: serde_json::Value =
                        serde_json::from_slice(&raw[header_end..header_end + content_len])
                            .unwrap_or_default();
                    seen_srv
                        .lock()
                        .unwrap()
                        .push((method.clone(), path_q.to_string(), body.clone()));

                    let (status, resp) = match (method.as_str(), path.as_str()) {
                        ("GET", "/cloud/org/org-1") => (
                            "200 OK",
                            serde_json::json!({
                                "state": "ready",
                                "deviceId": "org-cloud-root",
                                "available": true,
                                "scope": "org",
                                "orgCloudEnabled": true,
                                "isAdmin": true,
                                "memberMonthlyCredits": 40.0,
                                "memberMonthlyCap": 1000.0
                            }),
                        ),
                        ("GET", "/cloud/org-1") => (
                            "200 OK",
                            serde_json::json!({
                                "state": "ready",
                                "deviceId": "cloud-personal",
                                "available": true,
                                "scope": "personal"
                            }),
                        ),
                        ("GET", "/cloud/org/org-1/billing") => (
                            "200 OK",
                            serde_json::json!({"available": true, "hasCustomer": true}),
                        ),
                        ("GET", "/cloud/org/org-1/members/usage") => (
                            "200 OK",
                            serde_json::json!({
                                "month": "2026-12",
                                "orgCap": 10000,
                                "totalCredits": 40.0,
                                "members": [{
                                    "userId": "u-1",
                                    "credits": 40.0,
                                    "seconds": 120,
                                    "dollars": 0.02,
                                    "sessions": 1,
                                    "cap": 1000,
                                    "remainingCap": 960.0,
                                    "capExceeded": false
                                }]
                            }),
                        ),
                        ("PUT", "/cloud/org/org-1/members/u-1/cap") => (
                            "200 OK",
                            serde_json::json!({
                                "month": "2026-12",
                                "orgCap": 10000,
                                "totalCredits": 40.0,
                                "members": [{
                                    "userId": "u-1",
                                    "credits": 40.0,
                                    "seconds": 120,
                                    "dollars": 0.02,
                                    "sessions": 1,
                                    "cap": body["monthlyCreditCap"],
                                    "remainingCap": null,
                                    "capExceeded": false
                                }]
                            }),
                        ),
                        ("GET", "/vault/org/org-1") => (
                            "200 OK",
                            serde_json::json!({
                                "connections": [],
                                "devices": [],
                                "available": true,
                                "scope": "org",
                                "allowLocalVaultLeases": true,
                                "isAdmin": true
                            }),
                        ),
                        ("POST", "/vault/org/org-1/devices/enroll") => (
                            "200 OK",
                            serde_json::json!({
                                "connections": [],
                                "devices": [{
                                    "deviceId": body["deviceId"],
                                    "kind": body["kind"],
                                    "enrolledAt": 123
                                }],
                                "available": true,
                                "scope": "org",
                                "allowLocalVaultLeases": true,
                                "isAdmin": false
                            }),
                        ),
                        ("GET", "/vault/org/org-1/github/repos") => (
                            "200 OK",
                            serde_json::json!({
                                "repos": [{
                                    "fullName": "acme/org-repo",
                                    "cloneUrl": "https://github.com/acme/org-repo.git",
                                    "defaultBranch": "main",
                                    "private": true,
                                    "pushedAt": 10
                                }]
                            }),
                        ),
                        ("GET", "/vault/org/org-1/github/branches") => (
                            "200 OK",
                            serde_json::json!({ "branches": ["dev", "main"] }),
                        ),
                        ("POST", "/cloud/org/org-1/sessions") => (
                            "200 OK",
                            serde_json::json!({
                                "chatId": body["chatId"],
                                "deviceId": "org-cloud-vm-1",
                                "spaceId": body["spaceId"],
                                "repo": "acme/org-repo",
                                "path": "/workspace/org-repo",
                                "state": "provisioning",
                                "createdAt": 10,
                                "createdByUserId": "u-1",
                                "scope": "org"
                            }),
                        ),
                        ("POST", "/cloud/org/org-1/sessions/chat-org-1/wake")
                        | ("POST", "/cloud/org/org-1/sessions/chat-org-share/wake")
                        | ("POST", "/cloud/org/org-1/sessions/chat-org-1/sleep")
                        | ("POST", "/cloud/org/org-1/sessions/chat-org-1/retry")
                        | ("POST", "/cloud/org/org-1/sessions/chat-org-1/reach") => (
                            "200 OK",
                            serde_json::json!({
                                "chatId": "chat-org-1",
                                "deviceId": "org-cloud-vm-1",
                                "spaceId": "sp-org",
                                "state": "ready",
                                "createdAt": 10,
                                "scope": "org"
                            }),
                        ),
                        ("DELETE", "/cloud/org/org-1/sessions/chat-org-1") => (
                            "200 OK",
                            serde_json::json!({
                                "chatId": "chat-org-1",
                                "deviceId": "org-cloud-vm-1",
                                "spaceId": "sp-org",
                                "state": "deleting",
                                "createdAt": 10,
                                "scope": "org"
                            }),
                        ),
                        ("POST", "/cloud/org-1/sessions/chat-personal-1/wake") => (
                            "200 OK",
                            serde_json::json!({
                                "chatId": "chat-personal-1",
                                "deviceId": "cloud-vm-1",
                                "spaceId": "sp-org",
                                "state": "ready",
                                "createdAt": 10,
                                "scope": "personal"
                            }),
                        ),
                        ("PUT", "/org/org-1/shares/chat-org-1") => (
                            "200 OK",
                            serde_json::json!({
                                "share": {
                                    "chatId": "chat-org-1",
                                    "rootChatId": "chat-org-1",
                                    "orgId": "org-1",
                                    "ownerUserId": "u-1",
                                    "hostDeviceId": body["hostDeviceId"],
                                    "hostKind": body["hostKind"],
                                    "title": "Org chat",
                                    "orgRole": "driver",
                                    "role": "owner",
                                    "updatedAt": 1
                                }
                            }),
                        ),
                        ("PUT", "/org/org-1/shares/chat-personal-1") => (
                            "200 OK",
                            serde_json::json!({
                                "share": {
                                    "chatId": "chat-personal-1",
                                    "rootChatId": "chat-personal-1",
                                    "orgId": "org-1",
                                    "ownerUserId": "u-1",
                                    "hostDeviceId": body["hostDeviceId"],
                                    "hostKind": body["hostKind"],
                                    "title": "Personal chat",
                                    "orgRole": "driver",
                                    "role": "owner",
                                    "updatedAt": 1
                                }
                            }),
                        ),
                        ("POST", "/cloud/org/org-1/sessions/chat-cap/wake") => (
                            "403 Forbidden",
                            serde_json::json!({ "error": "member_spend_cap_exceeded" }),
                        ),
                        _ => ("404 Not Found", serde_json::json!({ "error": "not_found" })),
                    };
                    let payload = resp.to_string();
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });

        let root = tempfile::tempdir().unwrap();
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("laptop-host")
            .with_org(Some("org-1".into()));
        let core = crate::EngineCore::assemble_with_identity(
            root.path(),
            Arc::new(crate::default_registry()),
            HarnessId::Mock,
            Some(edge),
            "org-1",
            "u-1",
        )
        .unwrap();
        core.workspace
            .create_cloud_space(
                "sp-org",
                "org-cloud-root",
                "/workspace/org-repo",
                Some("OrgRepo".into()),
                "acme/org-repo",
            )
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "chat-personal-1",
                Some("sp-org"),
                Some("cloud-vm-1"),
                Some("cloud-vm-1"),
                None,
                None,
                None,
                None,
            )
            .unwrap();
        core.org_sync.seed_shares_for_test(vec![make_share(
            "chat-org-share",
            "org-cloud-vm-9",
            SessionHostKind::OrgCloud,
            Some("sp-org"),
        )]);
        let rpc = core.rpc_service();

        // 1. Personal vs Org scope routing for CloudStatus & VaultStatus & OrgCloudMemberUsage & SetMemberCap
        let RpcReply::Value(personal_v) = rpc
            .handle(methods::CLOUD_STATUS, serde_json::json!({}))
            .await
            .unwrap()
        else {
            panic!("expected personal CloudStatus");
        };
        let personal_status: CloudStatus = serde_json::from_value(personal_v).unwrap();
        assert_eq!(personal_status.device_id.as_deref(), Some("cloud-personal"));

        let RpcReply::Value(org_v) = rpc
            .handle(methods::CLOUD_STATUS, serde_json::json!({ "scope": "org" }))
            .await
            .unwrap()
        else {
            panic!("expected org CloudStatus");
        };
        let org_status: CloudStatus = serde_json::from_value(org_v).unwrap();
        assert_eq!(org_status.scope, Some(CloudScope::Org));
        assert_eq!(org_status.org_cloud_enabled, Some(true));
        assert_eq!(org_status.is_admin, Some(true));
        assert_eq!(org_status.member_monthly_credits, Some(40.0));
        assert_eq!(org_status.member_monthly_cap, Some(1000.0));

        let RpcReply::Value(usage_v) = rpc
            .handle(
                methods::ORG_CLOUD_MEMBER_USAGE,
                serde_json::json!({ "month": "2026-12" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected OrgCloudUsageSummary");
        };
        let usage: OrgCloudUsageSummary = serde_json::from_value(usage_v).unwrap();
        assert_eq!(usage.members[0].user_id, "u-1");

        let RpcReply::Value(cap_v) = rpc
            .handle(
                methods::ORG_CLOUD_SET_MEMBER_CAP,
                serde_json::json!({ "userId": "u-1", "monthlyCreditCap": 2000 }),
            )
            .await
            .unwrap()
        else {
            panic!("expected capped OrgCloudUsageSummary");
        };
        let capped: OrgCloudUsageSummary = serde_json::from_value(cap_v).unwrap();
        assert_eq!(capped.members[0].cap, Some(2000.0));

        // 2. OrgVaultEnrollDevice generates/reuses vault-device-key and enrolls local device_id.
        let RpcReply::Value(enroll_v) = rpc
            .handle(methods::ORG_VAULT_ENROLL_DEVICE, serde_json::json!({}))
            .await
            .unwrap()
        else {
            panic!("expected VaultStatus");
        };
        let enrolled: VaultStatus = serde_json::from_value(enroll_v).unwrap();
        assert_eq!(enrolled.scope, Some(CloudScope::Org));
        assert_eq!(enrolled.allow_local_vault_leases, Some(true));
        assert_eq!(enrolled.devices[0].device_id, core.device_id);
        let expected_pub = crate::mcp_servers::vault_client::LaptopDeviceKey::new(
            root.path(),
            &core.device_id,
        )
        .public_key_b64url()
        .unwrap();
        assert!(
            seen.lock().unwrap().iter().any(|(m, p, b)| {
                m == "POST"
                    && p == "/vault/org/org-1/devices/enroll"
                    && b["deviceId"] == core.device_id
                    && b["kind"] == "laptop"
                    && b["publicKey"] == expected_pub
            }),
            "enroll must reuse vault-device-key public key"
        );

        // 3. Mutate::CreateChat with cloudScope="org" & ForkChat with target.scope="org"
        let RpcReply::Value(created_v) = rpc
            .handle(
                methods::MUTATE,
                serde_json::json!({
                    "op": "createChat",
                    "chatId": "chat-org-1",
                    "spaceId": "sp-org",
                    "cloud": true,
                    "cloudScope": "org"
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected CreateChat reply");
        };
        assert_eq!(created_v["deviceId"], "org-cloud-vm-1");
        assert!(cielon_proto::is_org_cloud_device(
            created_v["deviceId"].as_str().unwrap()
        ));

        let src_doc = core.doc_host.open("chat-org-1").unwrap();
        src_doc
            .doc()
            .push_message(&cielon_doc::SessionMessageEntry {
                id: "m1".into(),
                role: cielon_doc::MessageRole::User,
                parts: vec![cielon_doc::MessagePart::Text {
                    id: "p1".into(),
                    text: "Hello Org Cloud".into(),
                }],
                created_at: 100,
                device_id: "org-cloud-vm-1".into(),
                status: Some(cielon_doc::MessageStatus::Complete),
                continuation_of: None,
                duration_ms: None,
                author_user_id: None,
                author_name: None,
                human_only: false,
            })
            .unwrap();
        let RpcReply::Value(fork_v) = rpc
            .handle(
                methods::FORK_CHAT,
                serde_json::json!({
                    "sourceChatId": "chat-org-1",
                    "target": {
                        "kind": "cloud",
                        "repoUrl": "acme/org-repo",
                        "branch": "main",
                        "scope": "org"
                    }
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected ForkChat reply");
        };
        let fork_res: ForkChatResult = serde_json::from_value(fork_v).unwrap();
        assert_eq!(fork_res.chat.device_id, "org-cloud-vm-1");

        // 4. Session lifecycle auto-detects Org scope when scope is omitted, while cloud-* uses personal.
        for (method, params) in [
            (methods::CLOUD_SESSION_WAKE, serde_json::json!({ "chatId": "chat-org-1" })),
            (methods::CLOUD_SESSION_SLEEP, serde_json::json!({ "chatId": "chat-org-1" })),
            (methods::CLOUD_SESSION_RETRY, serde_json::json!({ "chatId": "chat-org-1" })),
            (
                methods::CLOUD_SESSION_SET_REACH,
                serde_json::json!({ "chatId": "chat-org-1", "reach": "isolated" }),
            ),
            (
                methods::CLOUD_SESSION_WAKE,
                serde_json::json!({ "chatId": "chat-org-share" }),
            ),
            (methods::CLOUD_SESSION_DELETE, serde_json::json!({ "chatId": "chat-org-1" })),
            (methods::CLOUD_SESSION_WAKE, serde_json::json!({ "chatId": "chat-personal-1" })),
        ] {
            rpc.handle(method, params).await.unwrap();
        }
        {
            let log = seen.lock().unwrap();
            for expected_path in [
                "/cloud/org/org-1/sessions/chat-org-1/wake",
                "/cloud/org/org-1/sessions/chat-org-1/sleep",
                "/cloud/org/org-1/sessions/chat-org-1/retry",
                "/cloud/org/org-1/sessions/chat-org-1/reach",
                "/cloud/org/org-1/sessions/chat-org-share/wake",
                "/cloud/org/org-1/sessions/chat-org-1",
                "/cloud/org-1/sessions/chat-personal-1/wake",
            ] {
                assert!(
                    log.iter().any(|(_, p, _)| p == expected_path),
                    "expected {expected_path} in {log:?}"
                );
            }
        }

        // 5. UPDATE_CHAT_SHARE resolves OrgCloud vs PersonalCloud by device prefix
        //    even if caller supplies a mismatched hostKind ("local").
        let RpcReply::Value(org_share) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-org-1", "orgRole": "driver" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected org UpdateChatShare");
        };
        assert_eq!(org_share["share"]["hostKind"], "org_cloud");
        let RpcReply::Value(personal_share) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-personal-1", "orgRole": "driver" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected personal UpdateChatShare");
        };
        assert_eq!(personal_share["share"]["hostKind"], "personal_cloud");

        let RpcReply::Value(forced_personal) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({
                    "chatId": "chat-personal-1",
                    "hostDeviceId": "cloud-1",
                    "hostKind": "local",
                    "orgRole": "driver"
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected forced personal UpdateChatShare");
        };
        assert_eq!(forced_personal["share"]["hostKind"], "personal_cloud");

        let RpcReply::Value(forced_org) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({
                    "chatId": "chat-org-1",
                    "hostDeviceId": "org-cloud-1",
                    "hostKind": "local",
                    "orgRole": "driver"
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected forced org UpdateChatShare");
        };
        assert_eq!(forced_org["share"]["hostKind"], "org_cloud");

        // 6. ListGithubRepos & ListCloudBranches accept scope="org"
        rpc.handle(methods::LIST_GITHUB_REPOS, serde_json::json!({ "scope": "org" }))
            .await
            .unwrap();
        let RpcReply::Value(branches_v) = rpc
            .handle(
                methods::LIST_CLOUD_BRANCHES,
                serde_json::json!({ "repo": "acme/org-repo", "defaultBranch": "main", "scope": "org" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected branches");
        };
        assert_eq!(branches_v[0]["name"], "main");

        // 7. Structured error code preserved over RPC
        let Err(err) = rpc
            .handle(
                methods::CLOUD_SESSION_WAKE,
                serde_json::json!({ "chatId": "chat-cap", "scope": "org" }),
            )
            .await
        else {
            panic!("expected member_spend_cap_exceeded error");
        };
        assert!(err.to_string().contains("member_spend_cap_exceeded"), "{err}");

        // 8. Caller::Peer exclusion (even with grant=None) on all Org Cloud/Vault/Billing RPCs
        for (method, params) in [
            (methods::ORG_CLOUD_MEMBER_USAGE, serde_json::json!({})),
            (
                methods::ORG_CLOUD_SET_MEMBER_CAP,
                serde_json::json!({ "userId": "u-1", "monthlyCreditCap": 100 }),
            ),
            (methods::ORG_VAULT_ENROLL_DEVICE, serde_json::json!({})),
            (methods::CLOUD_STATUS, serde_json::json!({ "scope": "org" })),
            (methods::BILLING_STATUS, serde_json::json!({ "scope": "org" })),
            (methods::VAULT_STATUS, serde_json::json!({ "scope": "org" })),
            (methods::LIST_GITHUB_REPOS, serde_json::json!({ "scope": "org" })),
            (
                methods::LIST_CLOUD_BRANCHES,
                serde_json::json!({ "repo": "acme/org-repo", "scope": "org" }),
            ),
            (methods::LIST_AGENT_ACCOUNTS, serde_json::json!({ "scope": "org" })),
            (
                methods::CLOUD_SESSION_WAKE,
                serde_json::json!({ "chatId": "chat-org-1" }),
            ),
            (methods::ORG_SIGNING_KEYS_LIST, serde_json::json!({})),
            (
                methods::ORG_SIGNING_KEY_ADD,
                serde_json::json!({ "label": "k" }),
            ),
            (
                methods::ORG_SIGNING_KEY_REVOKE,
                serde_json::json!({ "key": "k" }),
            ),
            (methods::ORG_CATALOG_LIST, serde_json::json!({})),
            (
                methods::ORG_CATALOG_PUBLISH,
                serde_json::json!({ "kind": "plugin", "id": "p" }),
            ),
            (
                methods::ORG_CATALOG_UPDATE,
                serde_json::json!({ "kind": "plugin", "id": "p", "version": "1.0.0", "recommended": true }),
            ),
            (
                methods::ORG_CATALOG_DELETE,
                serde_json::json!({ "kind": "plugin", "id": "p", "version": "1.0.0" }),
            ),
            (
                methods::ORG_CATALOG_INSTALL,
                serde_json::json!({ "kind": "plugin", "id": "p", "version": "1.0.0" }),
            ),
            (methods::GET_ORG_POLICIES, serde_json::json!({})),
        ] {
            let res = cielon_rpc::with_caller(
                cielon_rpc::Caller::Peer {
                    device: Some("peer-dev".into()),
                    grant: None,
                },
                rpc.handle(method, params),
            )
            .await;
            assert!(
                matches!(res, Err(RpcError::PermissionDenied(_))),
                "{method} must reject Caller::Peer"
            );
        }

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn get_org_policies_returns_snapshot_for_local_and_agent_and_refuses_peer() {
        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            root.path(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let policies = cielon_proto::OrgPolicies {
            allow_whole_org_share: false,
            allow_local_host_drivers: false,
            allow_local_vault_leases: true,
            default_local_approval_owner_only: true,
            org_cloud_enabled: true,
            org_cloud_member_monthly_credit_cap: Some(2500),
        };
        let features = cielon_proto::OrgFeatures {
            multiplayer: true,
            driving: false,
            org_cloud: true,
            org_catalog: false,
        };
        core.org_sync.seed_policies_for_test(Some("org-m6"), policies.clone());
        core.org_sync.seed_features_for_test(Some("org-m6"), features.clone());
        core.org_sync.seed_shares_for_test(Vec::new());
        let rpc = core.rpc_service();

        let RpcReply::Value(local_val) = rpc
            .handle(methods::GET_ORG_POLICIES, serde_json::json!({}))
            .await
            .unwrap()
        else {
            panic!("expected value reply");
        };
        assert_eq!(local_val["orgId"], "org-m6");
        assert_eq!(local_val["state"], "ready");
        let decoded: cielon_proto::OrgPolicies =
            serde_json::from_value(local_val["policies"].clone()).unwrap();
        assert_eq!(decoded, policies);
        let decoded_features: cielon_proto::OrgFeatures =
            serde_json::from_value(local_val["features"].clone()).unwrap();
        assert_eq!(decoded_features, features);

        let RpcReply::Value(agent_val) = cielon_rpc::with_caller(
            cielon_rpc::Caller::Agent {
                chat: Some("chat-1".into()),
            },
            rpc.handle(methods::GET_ORG_POLICIES, serde_json::json!({})),
        )
        .await
        .unwrap()
        else {
            panic!("expected value reply for agent");
        };
        assert_eq!(agent_val, local_val);

        for grant in [
            None,
            Some(cielon_proto::SharedPeerGrant {
                user_id: "u-peer".into(),
                org_id: "org-m6".into(),
                chat_id: "chat-1".into(),
                root_chat_id: "chat-1".into(),
                space_id: None,
                role: cielon_proto::ShareRole::Driver,
                host_kind: cielon_proto::SessionHostKind::Local,
                allow_file_write: false,
                allow_terminal: false,
                owner_only_approvals: true,
                control_grant_id: None,
                expires_at: None,
                host_device_id: None,
            }),
        ] {
            let err = cielon_rpc::with_caller(
                cielon_rpc::Caller::Peer {
                    device: Some("peer-dev".into()),
                    grant,
                },
                rpc.handle(methods::GET_ORG_POLICIES, serde_json::json!({})),
            )
            .await;
            assert!(
                matches!(err, Err(RpcError::PermissionDenied(_))),
                "GetOrgPolicies must refuse Caller::Peer"
            );
        }

        core.shutdown().await;
    }

    #[tokio::test]
    async fn mutate_rename_chat_syncs_owned_share_title_to_org_room() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let cap_srv = captured.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let cap = cap_srv.clone();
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
                    if method != "PUT" || path != "/org/org-rename/shares/chat-shared-rename" {
                        let wire = "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                        let _ = socket.write_all(wire.as_bytes()).await;
                        return;
                    }
                    let body: serde_json::Value =
                        serde_json::from_slice(&raw[header_end..header_end + content_len])
                            .unwrap_or_default();
                    let title = body["title"].as_str().unwrap_or_default().to_string();
                    cap.lock().unwrap().push(title.clone());
                    let resp = serde_json::json!({
                        "share": {
                            "chatId": "chat-shared-rename",
                            "rootChatId": "chat-shared-rename",
                            "orgId": "org-rename",
                            "ownerUserId": "u-owner",
                            "hostDeviceId": "dev-host",
                            "hostKind": "local",
                            "title": title,
                            "orgRole": "viewer",
                            "localTerminalOptIn": false,
                            "localWriteOptIn": false,
                            "ownerOnlyApprovals": true,
                            "frozen": false,
                            "aclVersion": 2,
                            "updatedAt": 200,
                            "role": "owner",
                            "members": []
                        }
                    })
                    .to_string();
                    let wire = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = socket.write_all(wire.as_bytes()).await;
                });
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-host")
            .with_org(Some("org-rename".into()));
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(crate::HarnessRegistry::new()),
            cielon_proto::HarnessId::Codex,
            Some(edge),
        )
        .unwrap();
        core.workspace
            .create_chat("chat-shared-rename", None, Some("dev-host"), None, None)
            .unwrap();
        core.workspace
            .rename_chat("chat-shared-rename", "Old Shared Title")
            .unwrap();
        core.org_sync.seed_shares_for_test(vec![cielon_proto::ShareSummary {
            chat_id: "chat-shared-rename".into(),
            root_chat_id: "chat-shared-rename".into(),
            org_id: "org-rename".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: "dev-host".into(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Old Shared Title".into(),
            org_role: cielon_proto::OrgShareRole::Viewer,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: cielon_proto::ShareRole::Owner,
            members: Vec::new(),
            supports_control_grants: false,
            owner_driven_reason: None,
        }]);

        let rpc = core.rpc_service();
        rpc.handle(
            methods::MUTATE,
            serde_json::json!({
                "op": "renameChat",
                "chatId": "chat-shared-rename",
                "title": "New Multiplayer Title"
            }),
        )
        .await
        .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if core
                    .org_sync
                    .direct_share_for("chat-shared-rename")
                    .is_some_and(|s| s.title == "New Multiplayer Title")
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("Mutate renameChat should sync share title to OrgRoom");

        assert_eq!(
            *captured.lock().unwrap(),
            vec!["New Multiplayer Title".to_string()]
        );
        assert_eq!(
            core.workspace
                .chat("chat-shared-rename")
                .unwrap()
                .unwrap()
                .title
                .as_deref(),
            Some("New Multiplayer Title")
        );

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn set_chat_presence_left_does_not_reopen_closed_or_unopened_chat() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(crate::HarnessRegistry::new()),
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        let chat_id = "chat-presence-leave-test";
        core.workspace
            .create_chat(chat_id, None, Some(core.doc_host.device_id()), None, None)
            .unwrap();
        assert!(
            core.doc_host.get_open(chat_id).is_none(),
            "chat should not be open before first open"
        );

        let rpc = core.rpc_service();
        // Sending Left for an unopened chat must succeed without re-opening it from SQLite.
        rpc.handle(
            methods::SET_CHAT_PRESENCE,
            serde_json::json!({ "chatId": chat_id, "state": "left" }),
        )
        .await
        .unwrap();
        assert!(
            core.doc_host.get_open(chat_id).is_none(),
            "SetChatPresence(Left) must not re-open an unopened chat"
        );

        // Sending Viewing opens the chat normally.
        rpc.handle(
            methods::SET_CHAT_PRESENCE,
            serde_json::json!({ "chatId": chat_id, "state": "viewing" }),
        )
        .await
        .unwrap();
        assert!(
            core.doc_host.get_open(chat_id).is_some(),
            "SetChatPresence(Viewing) should open the chat"
        );

        // Sending Left while open succeeds and leaves the open handle intact.
        rpc.handle(
            methods::SET_CHAT_PRESENCE,
            serde_json::json!({ "chatId": chat_id, "state": "left" }),
        )
        .await
        .unwrap();

        // After purging/closing the chat, a delayed Left frame must not re-open it.
        core.doc_host.purge_chat_async(chat_id).await;
        assert!(core.doc_host.get_open(chat_id).is_none());
        rpc.handle(
            methods::SET_CHAT_PRESENCE,
            serde_json::json!({ "chatId": chat_id, "state": "left" }),
        )
        .await
        .unwrap();
        assert!(
            core.doc_host.get_open(chat_id).is_none(),
            "SetChatPresence(Left) must not re-open a closed/purged chat"
        );

        core.shutdown().await;
    }

    #[tokio::test]
    async fn non_owner_cannot_delete_or_archive_shared_chat_and_no_tombstone_written() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(crate::HarnessRegistry::new()),
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        core.org_sync.seed_shares_for_test(vec![cielon_proto::ShareSummary {
            chat_id: "teammate-chat".into(),
            root_chat_id: "teammate-chat".into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: "owner-mac".into(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Teammate Session".into(),
            org_role: cielon_proto::OrgShareRole::Driver,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: cielon_proto::ShareRole::Driver,
            members: Vec::new(),
            supports_control_grants: true,
            owner_driven_reason: None,
        }]);

        let rpc = core.rpc_service();
        let Err(del_err) = rpc
            .handle(
                methods::MUTATE,
                serde_json::json!({ "op": "deleteChat", "chatId": "teammate-chat" }),
            )
            .await
        else {
            panic!("expected PermissionDenied for guest deleteChat");
        };
        assert!(matches!(del_err, RpcError::PermissionDenied(_)), "{del_err:?}");
        assert!(
            !core.workspace.chat_deleted("teammate-chat"),
            "guest delete rejection must NOT write a tombstone into guest RegistryDoc"
        );

        let Err(arch_err) = rpc
            .handle(
                methods::MUTATE,
                serde_json::json!({ "op": "setChatArchived", "chatId": "teammate-chat", "archived": true }),
            )
            .await
        else {
            panic!("expected PermissionDenied for guest setChatArchived");
        };
        assert!(matches!(arch_err, RpcError::PermissionDenied(_)), "{arch_err:?}");

        core.shutdown().await;
    }

    #[test]
    fn chat_descendants_cascades_local_and_cloud_children_and_grandchildren() {
        let now = chrono::Utc::now();
        let make = |id: &str, device_id: &str, parent: Option<&str>| cielon_proto::Chat {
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
            make("local-root", "dev-mac", None),
            make("cloud-child", "cloud-abc", Some("local-root")),
            make("local-grandchild", "dev-mac", Some("cloud-child")),
            make("org-cloud-great", "org-cloud-xyz", Some("local-grandchild")),
            make("unrelated", "cloud-other", None),
        ];
        let mut desc = chat_descendants(&chats, "local-root");
        desc.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            desc,
            vec![
                ("cloud-child".into(), Some(cielon_proto::CloudScope::Personal)),
                ("local-grandchild".into(), None),
                ("org-cloud-great".into(), Some(cielon_proto::CloudScope::Org)),
            ]
        );
    }

    #[tokio::test]
    async fn watch_shared_chats_propagates_share_remove_reason_and_child_ids() {
        let temp = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(crate::HarnessRegistry::new()),
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();
        core.org_sync.seed_shares_for_test(vec![cielon_proto::ShareSummary {
            chat_id: "root-chat".into(),
            root_chat_id: "root-chat".into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: core.device_id.clone(),
            host_kind: cielon_proto::SessionHostKind::Local,
            space_id: None,
            repo_id: None,
            github_repo: None,
            branch: None,
            title: "Owned Share".into(),
            org_role: cielon_proto::OrgShareRole::None,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: 100,
            role: cielon_proto::ShareRole::Owner,
            members: Vec::new(),
            supports_control_grants: true,
            owner_driven_reason: None,
        }]);

        let rpc = core.rpc_service();
        let RpcReply::Stream(mut stream) = rpc
            .handle(methods::WATCH_SHARED_CHATS, serde_json::json!({}))
            .await
            .unwrap()
        else {
            panic!("expected WatchSharedChats stream");
        };
        let initial = stream.next().await.unwrap();
        let snap: cielon_proto::SharesFeedSnapshot = serde_json::from_value(initial).unwrap();
        assert_eq!(snap.shares.len(), 1);

        core.org_sync
            .delete_share_on_chat_delete("root-chat", &["child-a".into(), "child-b".into()]);

        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let item = stream.next().await.unwrap();
                if item.get("type").and_then(|v| v.as_str()) == Some("share_remove") {
                    return item;
                }
            }
        })
        .await
        .expect("expected share_remove frame on WatchSharedChats");

        assert_eq!(frame["chatId"], "root-chat");
        assert_eq!(frame["reason"], "chat_deleted");
        assert_eq!(frame["childChatIds"], serde_json::json!(["child-a", "child-b"]));

        drop(stream);
        core.shutdown().await;
    }

    #[tokio::test]
    async fn update_chat_share_and_set_chat_config_stamp_and_sync_owner_driven_reason() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let captured = std::sync::Arc::new(std::sync::Mutex::new(
            Vec::<(String, serde_json::Value)>::new(),
        ));
        let host_by_chat = std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::<String, String>::new(),
        ));
        let cap_srv = captured.clone();
        let hosts_srv = host_by_chat.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let cap = cap_srv.clone();
                let hosts = hosts_srv.clone();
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
                    if method != "PUT" || !path.starts_with("/org/org-od/shares/") {
                        let wire = "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                        let _ = socket.write_all(wire.as_bytes()).await;
                        return;
                    }
                    let chat_id = path.rsplit('/').next().unwrap_or_default().to_owned();
                    let body: serde_json::Value =
                        serde_json::from_slice(&raw[header_end..header_end + content_len])
                            .unwrap_or_default();
                    cap.lock().unwrap().push((chat_id.clone(), body.clone()));
                    let host_device_id = {
                        let mut map = hosts.lock().unwrap();
                        if let Some(h) = body.get("hostDeviceId").and_then(|v| v.as_str()) {
                            map.insert(chat_id.clone(), h.to_owned());
                            h.to_owned()
                        } else {
                            map.get(&chat_id)
                                .cloned()
                                .unwrap_or_else(|| "dev-host".to_owned())
                        }
                    };
                    let host_kind = body
                        .get("hostKind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("local");
                    let reason = body
                        .get("ownerDrivenReason")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    let resp = serde_json::json!({
                        "share": {
                            "chatId": chat_id,
                            "rootChatId": chat_id,
                            "orgId": "org-od",
                            "ownerUserId": "u-owner",
                            "hostDeviceId": host_device_id,
                            "hostKind": host_kind,
                            "title": "Title",
                            "orgRole": "viewer",
                            "localTerminalOptIn": false,
                            "localWriteOptIn": false,
                            "ownerOnlyApprovals": true,
                            "frozen": false,
                            "aclVersion": 2,
                            "updatedAt": 200,
                            "role": "owner",
                            "members": [],
                            "supportsControlGrants": true,
                            "ownerDrivenReason": reason
                        }
                    })
                    .to_string();
                    let wire = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = socket.write_all(wire.as_bytes()).await;
                });
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("dev-host")
            .with_org(Some("org-od".into()));
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(temp.path()).unwrap(),
            std::sync::Arc::new(crate::HarnessRegistry::new()),
            cielon_proto::HarnessId::Codex,
            Some(edge),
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

        let make_cfg = |harness: cielon_proto::HarnessId| cielon_proto::ChatConfig {
            harness,
            model: None,
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
            access: cielon_proto::AccessMode::FullAccess,
            plan: false,
        };

        let local_dev = core.device_id.clone();
        core.workspace
            .create_chat("chat-local-agy", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace
            .set_chat_config("chat-local-agy", &make_cfg(cielon_proto::HarnessId::Antigravity))
            .unwrap();
        core.workspace
            .create_chat("chat-local-codex", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace
            .set_chat_config("chat-local-codex", &make_cfg(cielon_proto::HarnessId::Codex))
            .unwrap();
        core.workspace
            .create_chat("chat-local-claude", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace
            .set_chat_config("chat-local-claude", &make_cfg(cielon_proto::HarnessId::ClaudeCode))
            .unwrap();
        core.workspace
            .create_chat("chat-local-mock", None, Some(&local_dev), None, None)
            .unwrap();
        core.workspace
            .set_chat_config("chat-local-mock", &make_cfg(cielon_proto::HarnessId::Mock))
            .unwrap();
        core.workspace
            .create_chat("chat-remote-agy", None, Some("dev-remote"), None, None)
            .unwrap();
        core.workspace
            .set_chat_config("chat-remote-agy", &make_cfg(cielon_proto::HarnessId::Antigravity))
            .unwrap();

        let rpc = core.rpc_service();

        // 1. Local consumer Antigravity / Codex / Claude chats -> auto-stamp provider ownerDrivenReason.
        for (cid, expected) in [
            ("chat-local-agy", "antigravity_consumer_oauth"),
            ("chat-local-codex", "codex_consumer_oauth"),
            ("chat-local-claude", "claude_consumer_oauth"),
        ] {
            let RpcReply::Value(res) = rpc
                .handle(
                    methods::UPDATE_CHAT_SHARE,
                    serde_json::json!({ "chatId": cid, "orgRole": "viewer" }),
                )
                .await
                .unwrap()
            else {
                panic!("expected value");
            };
            assert_eq!(res["share"]["ownerDrivenReason"], expected, "{cid}");
        }

        // 2. A harness without proven credentials stays owner-driven.
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-local-mock", "orgRole": "viewer", "ownerDrivenReason": null }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert_eq!(
            res["share"]["ownerDrivenReason"],
            "unverified_provider_auth"
        );

        // 3. Remote-hosted chat -> MUST NOT auto-stamp ownerDrivenReason.
        rpc.handle(
            methods::UPDATE_CHAT_SHARE,
            serde_json::json!({
                "chatId": "chat-remote-agy",
                "hostDeviceId": "dev-remote",
                "orgRole": "viewer"
            }),
        )
        .await
        .unwrap();

        {
            let calls = captured.lock().unwrap();
            assert_eq!(calls.len(), 5);
            assert_eq!(calls[0].0, "chat-local-agy");
            assert_eq!(calls[0].1["ownerDrivenReason"], "antigravity_consumer_oauth");
            assert_eq!(calls[1].0, "chat-local-codex");
            assert_eq!(calls[1].1["ownerDrivenReason"], "codex_consumer_oauth");
            assert_eq!(calls[2].0, "chat-local-claude");
            assert_eq!(calls[2].1["ownerDrivenReason"], "claude_consumer_oauth");
            assert_eq!(calls[3].0, "chat-local-mock");
            assert_eq!(calls[3].1["ownerDrivenReason"], "unverified_provider_auth");
            assert_eq!(calls[4].0, "chat-remote-agy");
            assert!(
                calls[4].1.get("ownerDrivenReason").is_none(),
                "remote host update must not fabricate ownerDrivenReason: {:?}",
                calls[4].1
            );
        }
        captured.lock().unwrap().clear();

        // 4. Mutate setChatConfig switching owned local shared chat Mock -> Antigravity -> Codex -> ClaudeCode -> Mock
        //    automatically syncs ownerDrivenReason to OrgRoom!
        for (harness_str, expected) in [
            ("antigravity", Some("antigravity_consumer_oauth")),
            ("codex", Some("codex_consumer_oauth")),
            ("claude-code", Some("claude_consumer_oauth")),
            ("mock", Some("unverified_provider_auth")),
        ] {
            rpc.handle(
                methods::MUTATE,
                serde_json::json!({
                    "op": "setChatConfig",
                    "chatId": "chat-local-mock",
                    "config": {
                        "harness": harness_str,
                        "sandbox": "workspace-write",
                        "access": "full-access"
                    }
                }),
            )
            .await
            .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    if core
                        .org_sync
                        .direct_share_for("chat-local-mock")
                        .and_then(|s| s.owner_driven_reason)
                        .as_deref()
                        == expected
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("setChatConfig -> {harness_str} should sync {expected:?}"));
        }

        let sync_calls = captured.lock().unwrap().clone();
        assert_eq!(sync_calls.len(), 4);
        assert_eq!(sync_calls[0].1["ownerDrivenReason"], "antigravity_consumer_oauth");
        assert_eq!(sync_calls[1].1["ownerDrivenReason"], "codex_consumer_oauth");
        assert_eq!(sync_calls[2].1["ownerDrivenReason"], "claude_consumer_oauth");
        assert_eq!(sync_calls[3].1["ownerDrivenReason"], "unverified_provider_auth");

        core.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn update_chat_share_and_set_chat_config_personal_cloud_and_org_cloud_owner_driven_reason()
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        struct VaultReplyState {
            status: &'static str,
            body: serde_json::Value,
        }

        let vault_state = std::sync::Arc::new(std::sync::Mutex::new(VaultReplyState {
            status: "200 OK",
            body: serde_json::json!({
                "connections": [],
                "devices": [],
                "available": true,
                "scope": "personal"
            }),
        }));
        let captured = std::sync::Arc::new(std::sync::Mutex::new(
            Vec::<(String, serde_json::Value)>::new(),
        ));
        let share_meta = std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::<String, (String, String)>::new(),
        ));

        let vault_srv = vault_state.clone();
        let cap_srv = captured.clone();
        let meta_srv = share_meta.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let vault_srv = vault_srv.clone();
                let cap = cap_srv.clone();
                let meta = meta_srv.clone();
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

                    if method == "GET" && path == "/vault/org-pc" {
                        let (status, resp) = {
                            let state = vault_srv.lock().unwrap();
                            (state.status, state.body.to_string())
                        };
                        let wire = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp.len(),
                            resp
                        );
                        let _ = socket.write_all(wire.as_bytes()).await;
                        return;
                    }

                    if method == "PUT" && path.starts_with("/org/org-pc/shares/") {
                        let chat_id = path.rsplit('/').next().unwrap_or_default().to_owned();
                        let body: serde_json::Value =
                            serde_json::from_slice(&raw[header_end..header_end + content_len])
                                .unwrap_or_default();
                        cap.lock().unwrap().push((chat_id.clone(), body.clone()));
                        let (host_device_id, host_kind) = {
                            let mut map = meta.lock().unwrap();
                            let prev = map.get(&chat_id).cloned();
                            let dev = body
                                .get("hostDeviceId")
                                .and_then(|v| v.as_str())
                                .map(str::to_owned)
                                .or_else(|| prev.as_ref().map(|p| p.0.clone()))
                                .unwrap_or_else(|| "cloud-vm-1".to_owned());
                            let kind = body
                                .get("hostKind")
                                .and_then(|v| v.as_str())
                                .map(str::to_owned)
                                .or_else(|| prev.as_ref().map(|p| p.1.clone()))
                                .unwrap_or_else(|| "personal_cloud".to_owned());
                            map.insert(chat_id.clone(), (dev.clone(), kind.clone()));
                            (dev, kind)
                        };
                        let reason = body
                            .get("ownerDrivenReason")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        let resp = serde_json::json!({
                            "share": {
                                "chatId": chat_id,
                                "rootChatId": chat_id,
                                "orgId": "org-pc",
                                "ownerUserId": "u-owner",
                                "hostDeviceId": host_device_id,
                                "hostKind": host_kind,
                                "title": "Cloud Share",
                                "orgRole": "viewer",
                                "localTerminalOptIn": false,
                                "localWriteOptIn": false,
                                "ownerOnlyApprovals": true,
                                "frozen": false,
                                "aclVersion": 2,
                                "updatedAt": 200,
                                "role": "owner",
                                "members": [],
                                "supportsControlGrants": true,
                                "ownerDrivenReason": reason
                            }
                        })
                        .to_string();
                        let wire = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            resp.len(),
                            resp
                        );
                        let _ = socket.write_all(wire.as_bytes()).await;
                        return;
                    }

                    let wire = "HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    let _ = socket.write_all(wire.as_bytes()).await;
                });
            }
        });

        let set_vault = |connections: serde_json::Value| {
            let mut state = vault_state.lock().unwrap();
            state.status = "200 OK";
            state.body = serde_json::json!({
                "connections": connections,
                "devices": [],
                "available": true,
                "scope": "personal"
            });
        };

        let make_cfg = |harness: cielon_proto::HarnessId| cielon_proto::ChatConfig {
            harness,
            model: None,
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
            access: cielon_proto::AccessMode::FullAccess,
            plan: false,
        };

        // --- Part A: Owner's Desktop engine managing Personal Cloud & Org Cloud shares ---
        let desktop_dir = tempfile::tempdir().unwrap();
        let edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("laptop-owner")
            .with_org(Some("org-pc".into()));
        let desktop = crate::EngineCore::assemble_with_identity(
            desktop_dir.path(),
            std::sync::Arc::new(crate::HarnessRegistry::new()),
            cielon_proto::HarnessId::Mock,
            Some(edge),
            "org-pc",
            "u-owner",
        )
        .unwrap();

        // Register Cloud devices with PROVIDER_SWITCH_V1 so SetChatConfig harness switches are allowed.
        for dev_id in ["cloud-vm-1", "org-cloud-vm-1"] {
            desktop.workspace.upsert_device_row(&cielon_proto::Device {
                id: dev_id.into(),
                name: dev_id.into(),
                platform: "cloud".into(),
                last_seen_at: Some(chrono::Utc::now()),
                created_at: None,
                version: None,
                cursor_sdk_version: None,
                capabilities: vec![cielon_proto::capabilities::PROVIDER_SWITCH_V1.into()],
            });
        }

        for (cid, dev, harness) in [
            ("chat-pc-codex", "cloud-vm-1", cielon_proto::HarnessId::Codex),
            ("chat-pc-claude", "cloud-vm-1", cielon_proto::HarnessId::ClaudeCode),
            ("chat-pc-agy", "cloud-vm-1", cielon_proto::HarnessId::Antigravity),
            ("chat-pc-switch", "cloud-vm-1", cielon_proto::HarnessId::Mock),
            ("chat-org-codex", "org-cloud-vm-1", cielon_proto::HarnessId::Codex),
            ("chat-org-claude", "org-cloud-vm-1", cielon_proto::HarnessId::ClaudeCode),
            ("chat-org-agy", "org-cloud-vm-1", cielon_proto::HarnessId::Antigravity),
        ] {
            desktop
                .workspace
                .create_chat(cid, None, Some(dev), None, None)
                .unwrap();
            desktop
                .workspace
                .set_chat_config(cid, &make_cfg(harness))
                .unwrap();
        }

        let rpc = desktop.rpc_service();

        // 1. Codex on Personal Cloud:
        //    - Codex OAuth connected -> stamps codex_consumer_oauth
        //    - Both Codex OAuth + OpenAI key active -> stamps codex_consumer_oauth
        //    - OpenAI API key only (Codex deactivated) -> stamps null
        set_vault(serde_json::json!([
            { "provider": "codex", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": true }
        ]));
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-pc-codex", "orgRole": "viewer" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert_eq!(res["share"]["ownerDrivenReason"], "codex_consumer_oauth");

        set_vault(serde_json::json!([
            { "provider": "codex", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": true },
            { "provider": "openai-key", "status": "connected", "updatedAt": 2, "accounts": 1, "hasActive": true }
        ]));
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-pc-codex", "orgRole": "viewer" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert_eq!(res["share"]["ownerDrivenReason"], "codex_consumer_oauth");

        set_vault(serde_json::json!([
            { "provider": "codex", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": false },
            { "provider": "openai-key", "status": "connected", "updatedAt": 2, "accounts": 1, "hasActive": true }
        ]));
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-pc-codex", "orgRole": "viewer" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert!(res["share"].get("ownerDrivenReason").is_none());

        // 2. Claude Code on Personal Cloud:
        //    - Claude OAuth connected -> stamps claude_consumer_oauth
        //    - Anthropic API key only -> stamps null
        set_vault(serde_json::json!([
            { "provider": "claude", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": true }
        ]));
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-pc-claude", "orgRole": "viewer" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert_eq!(res["share"]["ownerDrivenReason"], "claude_consumer_oauth");

        set_vault(serde_json::json!([
            { "provider": "anthropic-key", "status": "connected", "updatedAt": 2, "accounts": 1, "hasActive": true }
        ]));
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-pc-claude", "orgRole": "viewer" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert!(res["share"].get("ownerDrivenReason").is_none());

        // 3. Antigravity on Personal Cloud:
        //    - Without Gemini API key -> stamps antigravity_consumer_oauth
        //    - With Gemini API key -> stamps null
        set_vault(serde_json::json!([]));
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-pc-agy", "orgRole": "viewer" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert_eq!(res["share"]["ownerDrivenReason"], "antigravity_consumer_oauth");

        set_vault(serde_json::json!([
            { "provider": "gemini-key", "status": "connected", "updatedAt": 2, "accounts": 1, "hasActive": true }
        ]));
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-pc-agy", "orgRole": "viewer" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert!(res["share"].get("ownerDrivenReason").is_none());

        // 4. Explicit ownerDrivenReason is respected, and temporarily unavailable Vault does not fail UPDATE_CHAT_SHARE.
        let RpcReply::Value(res) = rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({
                    "chatId": "chat-pc-agy",
                    "orgRole": "viewer",
                    "ownerDrivenReason": "antigravity_consumer_oauth"
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value");
        };
        assert_eq!(res["share"]["ownerDrivenReason"], "antigravity_consumer_oauth");

        {
            let mut state = vault_state.lock().unwrap();
            state.status = "503 Service Unavailable";
            state.body = serde_json::json!({ "error": "unavailable" });
        }
        rpc.handle(
            methods::UPDATE_CHAT_SHARE,
            serde_json::json!({ "chatId": "chat-pc-codex", "orgRole": "viewer" }),
        )
        .await
        .expect("vault outage must not fail UPDATE_CHAT_SHARE");

        // 5. Org Cloud shares NEVER stamp ownerDrivenReason (even when Personal Vault has consumer OAuth).
        set_vault(serde_json::json!([
            { "provider": "codex", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": true },
            { "provider": "claude", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": true }
        ]));
        for cid in ["chat-org-codex", "chat-org-claude", "chat-org-agy"] {
            let RpcReply::Value(res) = rpc
                .handle(
                    methods::UPDATE_CHAT_SHARE,
                    serde_json::json!({ "chatId": cid, "orgRole": "driver" }),
                )
                .await
                .unwrap()
            else {
                panic!("expected value");
            };
            assert!(res["share"].get("ownerDrivenReason").is_none(), "{cid}");
        }

        {
            let calls = captured.lock().unwrap();
            assert_eq!(calls.len(), 12);
            assert_eq!(calls[0].1["ownerDrivenReason"], "codex_consumer_oauth");
            assert_eq!(calls[1].1["ownerDrivenReason"], "codex_consumer_oauth");
            assert_eq!(calls[2].1["ownerDrivenReason"], serde_json::Value::Null);
            assert_eq!(calls[3].1["ownerDrivenReason"], "claude_consumer_oauth");
            assert_eq!(calls[4].1["ownerDrivenReason"], serde_json::Value::Null);
            assert_eq!(calls[5].1["ownerDrivenReason"], "antigravity_consumer_oauth");
            assert_eq!(calls[6].1["ownerDrivenReason"], serde_json::Value::Null);
            assert_eq!(calls[7].1["ownerDrivenReason"], "antigravity_consumer_oauth");
            assert_eq!(calls[8].1["ownerDrivenReason"], "unverified_provider_auth");
            for idx in 9..12 {
                assert!(
                    calls[idx].1.get("ownerDrivenReason").is_none(),
                    "Org Cloud must never stamp ownerDrivenReason: {:?}",
                    calls[idx]
                );
            }
        }
        captured.lock().unwrap().clear();

        // 6. Desktop Mutate SetChatConfig on owned Personal Cloud share syncs ownerDrivenReason!
        //    Start with Mock shared on Personal Cloud, and Vault having Codex OAuth + Anthropic API key only.
        set_vault(serde_json::json!([
            { "provider": "codex", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": true },
            { "provider": "anthropic-key", "status": "connected", "updatedAt": 1, "accounts": 1, "hasActive": true }
        ]));
        rpc.handle(
            methods::UPDATE_CHAT_SHARE,
            serde_json::json!({ "chatId": "chat-pc-switch", "orgRole": "viewer" }),
        )
        .await
        .unwrap();
        captured.lock().unwrap().clear();

        for (harness_str, expected) in [
            ("codex", Some("codex_consumer_oauth")),
            ("claude-code", None),
            ("antigravity", Some("antigravity_consumer_oauth")),
            ("mock", Some("unverified_provider_auth")),
        ] {
            rpc.handle(
                methods::MUTATE,
                serde_json::json!({
                    "op": "setChatConfig",
                    "chatId": "chat-pc-switch",
                    "config": {
                        "harness": harness_str,
                        "sandbox": "workspace-write",
                        "access": "full-access"
                    }
                }),
            )
            .await
            .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    if desktop
                        .org_sync
                        .direct_share_for("chat-pc-switch")
                        .and_then(|s| s.owner_driven_reason)
                        .as_deref()
                        == expected
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!("Desktop PersonalCloud setChatConfig -> {harness_str} should sync {expected:?}")
            });
        }

        // Switching Org Cloud share harness must NOT send any ownerDrivenReason sync.
        rpc.handle(
            methods::MUTATE,
            serde_json::json!({
                "op": "setChatConfig",
                "chatId": "chat-org-codex",
                "config": {
                    "harness": "antigravity",
                    "sandbox": "workspace-write",
                    "access": "full-access"
                }
            }),
        )
        .await
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        {
            let sync_calls = captured.lock().unwrap().clone();
            assert_eq!(sync_calls.len(), 4, "unexpected calls: {sync_calls:?}");
            assert_eq!(sync_calls[0].0, "chat-pc-switch");
            assert_eq!(sync_calls[0].1["ownerDrivenReason"], "codex_consumer_oauth");
            assert_eq!(sync_calls[1].1["ownerDrivenReason"], serde_json::Value::Null);
            assert_eq!(
                sync_calls[2].1["ownerDrivenReason"],
                "antigravity_consumer_oauth"
            );
            assert_eq!(
                sync_calls[3].1["ownerDrivenReason"],
                "unverified_provider_auth"
            );
        }
        captured.lock().unwrap().clear();
        desktop.shutdown().await;

        // --- Part B: Personal Cloud runner itself (host_device_id == doc_host.device_id()) ---
        struct RunnerVaultEnv {
            enabled: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<cielon_proto::HarnessId>>>,
        }

        #[async_trait::async_trait]
        impl crate::registry::RunEnvironment for RunnerVaultEnv {
            async fn prepare(
                &self,
                _harness: cielon_proto::HarnessId,
                _chat_id: Option<&str>,
                _request: &mut cielon_proto::RunRequest,
            ) -> Result<(), String> {
                Ok(())
            }

            async fn has_cloud_vault_credential(&self, harness: cielon_proto::HarnessId) -> bool {
                self.enabled.lock().unwrap().contains(&harness)
            }
        }

        let runner_dir = tempfile::tempdir().unwrap();
        std::fs::write(runner_dir.path().join("device-id"), "cloud-runner-1").unwrap();
        let runner_registry = std::sync::Arc::new(crate::HarnessRegistry::new());
        let runner_enabled = std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashSet::from([cielon_proto::HarnessId::ClaudeCode]),
        ));
        runner_registry.set_run_environment(std::sync::Arc::new(RunnerVaultEnv {
            enabled: runner_enabled.clone(),
        }));
        let runner_edge = crate::EdgeConfig::with_static_token(format!("http://{addr}"), "tok-1")
            .with_device("cloud-runner-1")
            .with_org(Some("org-pc".into()));
        let runner = crate::EngineCore::assemble_with_identity(
            runner_dir.path(),
            runner_registry,
            cielon_proto::HarnessId::Mock,
            Some(runner_edge),
            "org-pc",
            "u-owner",
        )
        .unwrap();
        let empty_home = tempfile::tempdir().unwrap();
        runner.doc_host.set_provider_auth_test_override(
            Some(empty_home.path().to_path_buf()),
            Some(empty_home.path().to_path_buf()),
            std::collections::BTreeMap::new(),
        );
        let runner_dev = runner.device_id.clone();
        assert!(cielon_proto::is_cloud_device(&runner_dev, ""));
        runner
            .workspace
            .create_chat("chat-on-runner", None, Some(&runner_dev), None, None)
            .unwrap();
        runner
            .workspace
            .set_chat_config("chat-on-runner", &make_cfg(cielon_proto::HarnessId::Mock))
            .unwrap();

        let runner_rpc = runner.rpc_service();
        runner_rpc
            .handle(
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-on-runner", "orgRole": "viewer" }),
            )
            .await
            .unwrap();
        captured.lock().unwrap().clear();

        // On runner: Codex (no API key in RunEnvironment) -> codex_consumer_oauth;
        // ClaudeCode (API key enabled in RunEnvironment) -> null!
        for (harness_str, expected) in [
            ("codex", Some("codex_consumer_oauth")),
            ("claude-code", None),
        ] {
            runner_rpc
                .handle(
                    methods::MUTATE,
                    serde_json::json!({
                        "op": "setChatConfig",
                        "chatId": "chat-on-runner",
                        "config": {
                            "harness": harness_str,
                            "sandbox": "workspace-write",
                            "access": "full-access"
                        }
                    }),
                )
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    if runner
                        .org_sync
                        .direct_share_for("chat-on-runner")
                        .and_then(|s| s.owner_driven_reason)
                        .as_deref()
                        == expected
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!("Runner PersonalCloud setChatConfig -> {harness_str} should sync {expected:?}")
            });
        }

        let runner_calls = captured.lock().unwrap().clone();
        assert_eq!(runner_calls.len(), 2);
        assert_eq!(runner_calls[0].1["ownerDrivenReason"], "codex_consumer_oauth");
        assert_eq!(runner_calls[1].1["ownerDrivenReason"], serde_json::Value::Null);

        runner.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn local_import_share_mutations_control_grants_and_get_chat_share_enforce_caller_boundaries() {
        use cielon_proto::{OrgShareRole, ShareMember, ShareRole, ShareSummary};
        let root = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(root.path(), registry, HarnessId::Mock, None).unwrap();
        core.workspace
            .create_chat("chat-own", None, Some(&core.device_id), None, None)
            .unwrap();
        core.workspace
            .create_chat("chat-secret", None, Some(&core.device_id), None, None)
            .unwrap();
        core.workspace
            .create_chat_with_parent(
                "chat-child",
                None,
                Some(&core.device_id),
                None,
                None,
                Some("chat-own".into()),
            )
            .unwrap();

        let make_share = |id: &str, members| ShareSummary {
            chat_id: id.into(),
            root_chat_id: id.into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: core.device_id.clone(),
            role: ShareRole::Owner,
            org_role: OrgShareRole::None,
            members,
            ..Default::default()
        };
        core.org_sync.seed_shares_for_test(vec![
            make_share(
                "chat-own",
                vec![ShareMember {
                    user_id: "u-driver".into(),
                    role: ShareRole::Driver,
                    invited_by: "u-owner".into(),
                    created_at: 1,
                }],
            ),
            make_share("chat-secret", vec![]),
        ]);
        let rpc = core.rpc_service();

        let ungranted_peer = cielon_rpc::Caller::Peer {
            device: Some("peer-dev".into()),
            grant: None,
        };

        // 1. LOCAL_IMPORT_STATUS & IMPORT_LOCAL_WORKSPACE require Caller::Local.
        for method in [methods::LOCAL_IMPORT_STATUS, methods::IMPORT_LOCAL_WORKSPACE] {
            for caller in [
                ungranted_peer.clone(),
                cielon_rpc::Caller::Agent { chat: Some("chat-own".into()) },
                cielon_rpc::Caller::Agent { chat: None },
            ] {
                let res = cielon_rpc::with_caller(caller.clone(), rpc.handle(method, serde_json::json!({}))).await;
                assert!(
                    matches!(res, Err(RpcError::PermissionDenied(_))),
                    "{method} must deny {caller:?}"
                );
            }
        }

        // 2. Share & control-grant mutation RPCs must reject Caller::Peer { grant: None } and agents.
        for (method, params) in [
            (
                methods::UPDATE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-own", "orgRole": "viewer" }),
            ),
            (
                methods::DELETE_CHAT_SHARE,
                serde_json::json!({ "chatId": "chat-own" }),
            ),
            (
                methods::ADD_CHAT_SHARE_MEMBER,
                serde_json::json!({ "chatId": "chat-own", "userId": "u-x", "role": "viewer" }),
            ),
            (
                methods::REMOVE_CHAT_SHARE_MEMBER,
                serde_json::json!({ "chatId": "chat-own", "userId": "u-x" }),
            ),
            (
                methods::REQUEST_CHAT_CONTROL,
                serde_json::json!({ "chatId": "chat-own", "scope": "drive" }),
            ),
            (
                methods::UPDATE_CHAT_CONTROL_GRANT,
                serde_json::json!({ "chatId": "chat-own", "grantId": "g1", "action": "approve" }),
            ),
        ] {
            let peer_res = cielon_rpc::with_caller(
                ungranted_peer.clone(),
                rpc.handle(method, params.clone()),
            )
            .await;
            assert!(
                matches!(peer_res, Err(RpcError::PermissionDenied(_))),
                "{method} must reject Caller::Peer {{ grant: None }}"
            );
            let agent_res = cielon_rpc::with_caller(
                cielon_rpc::Caller::Agent { chat: Some("chat-own".into()) },
                rpc.handle(method, params),
            )
            .await;
            assert!(
                matches!(agent_res, Err(RpcError::PermissionDenied(_))),
                "{method} must reject Caller::Agent"
            );
        }

        // 3. GET_CHAT_SHARE enforces caller boundaries.
        // Peer (even grant=None) denied.
        assert!(matches!(
            cielon_rpc::with_caller(
                ungranted_peer,
                rpc.handle(methods::GET_CHAT_SHARE, serde_json::json!({ "chatId": "chat-own" })),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        // Unpinned agent denied.
        assert!(matches!(
            cielon_rpc::with_caller(
                cielon_rpc::Caller::Agent { chat: None },
                rpc.handle(methods::GET_CHAT_SHARE, serde_json::json!({ "chatId": "chat-own" })),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        // Driver turn in chat-own: cannot read chat-secret; reading chat-own returns Driver role.
        core.doc_host
            .record_turn_author("chat-own", Some("u-driver"), None);
        assert!(matches!(
            cielon_rpc::with_caller(
                cielon_rpc::Caller::Agent { chat: Some("chat-own".into()) },
                rpc.handle(methods::GET_CHAT_SHARE, serde_json::json!({ "chatId": "chat-secret" })),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        let RpcReply::Value(driver_share) = cielon_rpc::with_caller(
            cielon_rpc::Caller::Agent { chat: Some("chat-own".into()) },
            rpc.handle(methods::GET_CHAT_SHARE, serde_json::json!({ "chatId": "chat-own" })),
        )
        .await
        .unwrap() else {
            panic!("expected value");
        };
        assert_eq!(driver_share["share"]["chatId"], "chat-own");
        assert_eq!(driver_share["share"]["role"], "driver");

        // Owner turn in chat-own: still cannot query unrelated chat-secret, can query own chat.
        core.doc_host
            .record_turn_author("chat-own", Some("u-owner"), None);
        assert!(matches!(
            cielon_rpc::with_caller(
                cielon_rpc::Caller::Agent { chat: Some("chat-own".into()) },
                rpc.handle(methods::GET_CHAT_SHARE, serde_json::json!({ "chatId": "chat-secret" })),
            )
            .await,
            Err(RpcError::PermissionDenied(_))
        ));
        let RpcReply::Value(owner_share) = cielon_rpc::with_caller(
            cielon_rpc::Caller::Agent { chat: Some("chat-own".into()) },
            rpc.handle(methods::GET_CHAT_SHARE, serde_json::json!({ "chatId": "chat-own" })),
        )
        .await
        .unwrap() else {
            panic!("expected value");
        };
        assert_eq!(owner_share["share"]["chatId"], "chat-own");
        assert_eq!(owner_share["share"]["role"], "owner");

        core.shutdown().await;
    }
}
