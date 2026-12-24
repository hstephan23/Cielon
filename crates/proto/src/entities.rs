use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AccessMode, HarnessId, ReasoningLevel, SandboxLevel};

pub const MAX_SIDEBAR_PINS: usize = 200;

pub fn validate_sidebar_pin_update(
    current: &[String],
    next: &[String],
) -> Result<(), &'static str> {
    let mut seen = std::collections::HashSet::new();
    if next.iter().any(|id| id.is_empty() || !seen.insert(id)) {
        return Err("Sidebar pins must be non-empty and unique");
    }
    if next.len() > MAX_SIDEBAR_PINS && next.iter().any(|id| !current.contains(id)) {
        return Err("You can pin up to 200 sessions");
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarPreferences {
    #[serde(default)]
    pub pinned_session_ids: Vec<String>,
    #[serde(default)]
    pub sections: Vec<SidebarSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SidebarSection {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub session_ids: Vec<String>,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarPreferencesState {
    #[serde(default)]
    pub revision: u64,
    pub synced: bool,
    pub initialized: bool,
    #[serde(default)]
    pub pinned_session_ids: Vec<String>,
    #[serde(default)]
    pub sections: Vec<SidebarSection>,
}

impl SidebarPreferencesState {
    pub fn can_edit(&self) -> bool {
        self.synced || self.initialized
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_sdk_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

impl Device {
    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|value| value == capability)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Space {
    pub id: String,
    pub device_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub git_detected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_checked_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<SpaceIcon>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceIcon {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hue: Option<String>,
}

impl SpaceIcon {
    pub const MAX_EMOJI_BYTES: usize = 64;
    pub const MAX_IMAGE_URL_BYTES: usize = 1024;
    pub const MAX_HUE_BYTES: usize = 24;

    pub fn normalized(self) -> Result<Option<SpaceIcon>, &'static str> {
        let trim = |v: Option<String>| v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let (emoji, image, hue) = (trim(self.emoji), trim(self.image), trim(self.hue));
        if let Some(e) = &emoji
            && (e.len() > Self::MAX_EMOJI_BYTES || e.chars().any(char::is_control))
        {
            return Err("emoji");
        }
        if let Some(i) = &image
            && (i.len() > Self::MAX_IMAGE_URL_BYTES
                || !i.starts_with("https://")
                || i.chars().any(|c| c.is_control() || c.is_whitespace()))
        {
            return Err("image");
        }
        if let Some(h) = &hue
            && (h.len() > Self::MAX_HUE_BYTES || !h.chars().all(|c| c.is_ascii_lowercase()))
        {
            return Err("hue");
        }
        if emoji.is_some() && image.is_some() {
            return Err("both");
        }
        if emoji.is_none() && image.is_none() && hue.is_none() {
            return Ok(None);
        }
        Ok(Some(SpaceIcon { emoji, image, hue }))
    }
}

impl Space {
    pub fn display_name(&self) -> &str {
        if let Some(name) = self.name.as_deref()
            && !name.trim().is_empty()
        {
            return name;
        }
        let trimmed = self.path.trim_end_matches(['/', '\\']);
        trimmed
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.path)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "WireChatConfig", into = "WireChatConfig")]
pub struct ChatConfig {
    pub harness: HarnessId,
    pub model: Option<String>,
    pub reasoning: Option<ReasoningLevel>,
    /// A level set by a newer peer that this build has no variant for; shown and written back as-is.
    pub unrecognized_reasoning: Option<String>,
    pub model_options: serde_json::Map<String, serde_json::Value>,
    /// [`SandboxLevel::ReadOnly`] when the peer's value is unrecognized, the most restrictive.
    pub sandbox: SandboxLevel,
    /// A sandbox value set by a newer peer that this build has no variant for; written back as-is.
    pub unrecognized_sandbox: Option<String>,
    pub access: AccessMode,
    pub plan: bool,
}

impl ChatConfig {
    pub fn sandbox_wire(&self) -> String {
        match &self.unrecognized_sandbox {
            Some(raw) => raw.clone(),
            None => serde_json::to_value(self.sandbox)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
        }
    }

    pub fn reasoning_wire(&self) -> Option<String> {
        match self.reasoning {
            Some(level) => serde_json::to_value(level)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned)),
            None => self.unrecognized_reasoning.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireChatConfig {
    harness: String,
    model: Option<String>,
    reasoning: Option<WireReasoning>,
    #[serde(default)]
    model_options: serde_json::Map<String, serde_json::Value>,
    sandbox: WireSandbox,
    #[serde(default, skip_serializing_if = "AccessMode::is_full_access")]
    access: AccessMode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plan: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum WireReasoning {
    Known(ReasoningLevel),
    Unrecognized(String),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum WireSandbox {
    Known(SandboxLevel),
    Unrecognized(String),
}

impl TryFrom<WireChatConfig> for ChatConfig {
    type Error = String;

    fn try_from(w: WireChatConfig) -> Result<Self, String> {
        let harness = HarnessId::from_peer_slug(&w.harness)
            .ok_or_else(|| format!("malformed harness `{}`", w.harness))?;
        let (reasoning, unrecognized_reasoning) = match w.reasoning {
            Some(WireReasoning::Known(level)) => (Some(level), None),
            Some(WireReasoning::Unrecognized(raw)) => (None, Some(raw)),
            None => (None, None),
        };
        let (sandbox, unrecognized_sandbox) = match w.sandbox {
            WireSandbox::Known(level) => (level, None),
            WireSandbox::Unrecognized(raw) => (SandboxLevel::ReadOnly, Some(raw)),
        };
        Ok(ChatConfig {
            harness,
            model: w.model,
            reasoning,
            unrecognized_reasoning,
            model_options: w.model_options,
            sandbox,
            unrecognized_sandbox,
            access: w.access,
            plan: w.plan,
        })
    }
}

impl From<ChatConfig> for WireChatConfig {
    fn from(c: ChatConfig) -> Self {
        WireChatConfig {
            harness: c.harness.as_str().to_owned(),
            model: c.model,
            reasoning: c
                .reasoning
                .map(WireReasoning::Known)
                .or(c.unrecognized_reasoning.map(WireReasoning::Unrecognized)),
            model_options: c.model_options,
            sandbox: match c.unrecognized_sandbox {
                Some(raw) => WireSandbox::Unrecognized(raw),
                None => WireSandbox::Known(c.sandbox),
            },
            access: c.access,
            plan: c.plan,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSourceContext {
    pub checkout_id: String,
    pub repo_root: String,
    pub cwd: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub device_id: String,
    pub title: Option<String>,
    pub archived: bool,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub checkout_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_context: Option<ConversationSourceContext>,
    pub config: Option<ChatConfig>,
    pub last_message_preview: Option<String>,
    pub last_message_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session_harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_gen: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_chat_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_child_kind"
    )]
    pub child_kind: Option<ChildKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sleep: Option<ChatSleep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_usage: Option<Box<crate::ChatUsage>>,
    #[serde(
        default,
        skip_serializing_if = "crate::ChatKind::is_standard",
        deserialize_with = "crate::lenient_chat_kind"
    )]
    pub kind: crate::ChatKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigator: Option<Box<crate::NavigatorConfig>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSleep {
    pub until: DateTime<Utc>,
    pub at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub woke_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepState {
    Awake,
    Asleep { until: DateTime<Utc> },
    Woke { at: DateTime<Utc> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChildKind {
    Side,
    Subagent,
}

impl ChildKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChildKind::Side => "side",
            ChildKind::Subagent => "subagent",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "side" => Some(ChildKind::Side),
            "subagent" => Some(ChildKind::Subagent),
            _ => None,
        }
    }
}

pub fn lenient_child_kind<'de, D>(deserializer: D) -> Result<Option<ChildKind>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(serde_json::Value::as_str).and_then(ChildKind::parse))
}

impl Chat {
    pub fn is_top_level(&self) -> bool {
        self.parent_chat_id.is_none() && !crate::voice::is_orchestrator_chat(&self.id)
    }

    pub fn on_chat2(&self) -> bool {
        self.room_gen.unwrap_or(1) >= 2
    }

    pub fn is_navigator(&self) -> bool {
        self.kind == crate::ChatKind::Navigator || self.navigator.is_some()
    }
}

impl Chat {
    pub fn unseen(&self) -> bool {
        self.seen_marks().unseen()
    }

    pub fn seen_marks(&self) -> SeenMarks {
        SeenMarks {
            last_message_at: self.last_message_at,
            last_seen_at: self.last_seen_at,
        }
    }

    pub fn sleep_state(&self, now: DateTime<Utc>) -> SleepState {
        self.sleep
            .as_ref()
            .map_or(SleepState::Awake, |sleep| sleep.state(self.last_seen_at, now))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeenMarks {
    pub last_message_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
}

impl SeenMarks {
    pub fn unseen(&self) -> bool {
        match (self.last_message_at, self.last_seen_at) {
            (Some(msg), Some(seen)) => msg > seen,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

impl ChatSleep {
    pub fn state(&self, last_seen_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> SleepState {
        let woke = match self.woke_at {
            Some(at) => at,
            None if self.until > now => return SleepState::Asleep { until: self.until },
            None => self.until,
        };
        if last_seen_at.is_some_and(|seen| seen >= woke) {
            SleepState::Awake
        } else {
            SleepState::Woke { at: woke }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatIndicator {
    Working,
    AwaitingInput,
    Waiting,
    Errored,
    Completed,
    Idle,
}

pub fn chat_indicator(chat: &Chat, live: Option<&Session>) -> ChatIndicator {
    indicator_from(chat.seen_marks(), live, true)
}

pub(crate) fn indicator_from(
    chat: SeenMarks,
    live: Option<&Session>,
    terminal_activity: bool,
) -> ChatIndicator {
    let terminal = live
        .filter(|_| terminal_activity)
        .and_then(|s| s.terminal_activity.as_ref());
    let terminal_unseen = terminal.is_some_and(|activity| {
        chat.last_seen_at
            .is_none_or(|seen| activity.updated_at > seen)
    });
    match live.map(|s| {
        if terminal_activity {
            s.activity_status()
        } else {
            s.status
        }
    }) {
        Some(SessionStatus::Working)
            if live.is_some_and(|s| s.status == SessionStatus::Working && s.blocked_on_wait) =>
        {
            ChatIndicator::Waiting
        }
        Some(SessionStatus::Working) => ChatIndicator::Working,
        Some(SessionStatus::AwaitingInput) => ChatIndicator::AwaitingInput,
        Some(SessionStatus::Idle) if live.is_some_and(|s| s.waiting.is_some()) => {
            ChatIndicator::Waiting
        }
        _ if live.is_some_and(|s| s.status == SessionStatus::Errored) && chat.unseen()
            || terminal_unseen
                && terminal.is_some_and(|a| a.report.state == crate::ProgramState::Error) =>
        {
            ChatIndicator::Errored
        }
        _ if terminal_unseen
            && terminal.is_some_and(|a| a.report.state == crate::ProgramState::Done) =>
        {
            ChatIndicator::Completed
        }
        _ if chat.unseen()
            && !live.is_some_and(|s| {
                s.last_turn_outcome
                    .is_some_and(|o| o.status == crate::DoneStatus::Interrupted)
            }) =>
        {
            ChatIndicator::Completed
        }
        _ => ChatIndicator::Idle,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionStatus {
    Idle,
    Working,
    AwaitingInput,
    Errored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTurnOutcome {
    pub status: crate::DoneStatus,
    pub finished_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resumes: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_outcome: Option<NativeTurnOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_activity: Option<crate::TerminalActivity>,
    #[serde(default)]
    pub last_completed_turn: Option<String>,
    pub chat_id: String,
    pub device_id: String,
    pub status: SessionStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub running_subagents: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub background_tasks: Vec<BackgroundTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<SessionWaiting>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked_on_wait: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionWaiting {
    pub since: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<WaitingOn>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingOn {
    pub id: String,
    pub kind: WaitingKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<crate::HarnessId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
}

impl WaitingOn {
    pub fn runtime(id: impl Into<String>, kind: WaitingKind, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            label: label.into(),
            child_chat_id: None,
            device_id: None,
            harness: None,
            started_at: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WaitingKind {
    Agent,
    Process,
    SubagentChat,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTask {
    pub id: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTaskOutput {
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
}

pub const TOOL_OUTPUT_MAX_BYTES: usize = 1024 * 1024;
pub const TOOL_OUTPUT_CHUNK_BYTES: usize = 48 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutputChunk {
    pub text: String,
    pub next_offset: u64,
    pub done: bool,
    pub bytes: u64,
    pub lines: u64,
    #[serde(default)]
    pub trimmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

impl Session {
    pub fn activity_status(&self) -> SessionStatus {
        let terminal = self.terminal_activity.as_ref().map(|a| a.report.state);
        if self.status == SessionStatus::AwaitingInput
            || terminal == Some(crate::ProgramState::Blocked)
        {
            SessionStatus::AwaitingInput
        } else if self.status == SessionStatus::Working
            || terminal == Some(crate::ProgramState::Working)
        {
            SessionStatus::Working
        } else if self.status == SessionStatus::Errored
            || terminal == Some(crate::ProgramState::Error)
        {
            SessionStatus::Errored
        } else {
            SessionStatus::Idle
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repo {
    pub path: String,
    pub name: String,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoRef {
    pub name: String,
    #[serde(default)]
    pub current: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GitHistoryRefKind {
    Branch,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryRef {
    pub kind: GitHistoryRefKind,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryCommit {
    pub sha: String,
    pub parent_shas: Vec<String>,
    pub subject: String,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
    #[serde(default)]
    pub refs: Vec<GitHistoryRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryComparison {
    pub base: String,
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryPage {
    pub commits: Vec<GitHistoryCommit>,
    #[serde(default)]
    pub branch_tips: Vec<GitHistoryCommit>,
    pub head_sha: Option<String>,
    pub next_cursor: Option<usize>,
    pub total_count: Option<usize>,
    #[serde(default)]
    pub head_commit_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<GitHistoryComparison>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    pub repo_path: String,
    pub path: String,
    pub branch: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_repo: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub path: String,
    pub entries: Vec<FolderEntry>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorktreeSettings {
    pub use_custom_directory: bool,
    pub custom_directory: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSettingsStatus {
    pub settings: WorktreeSettings,
    pub default_directory: String,
    pub effective_directory: String,
    pub environment_override: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHomeFoldersRequest {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeFolderMatch {
    pub path: String,
    pub relative: String,
    pub is_repo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeFolderSearchResult {
    pub matches: Vec<HomeFolderMatch>,
    pub indexing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveEntry {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveListing {
    pub drives: Vec<DriveEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchMatch {
    pub path: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListWorkspaceDirectoryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub include_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDirectoryPage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation_capabilities: Option<WorkspaceMutationCapabilities>,
    pub directory: String,
    pub entries: Vec<WorkspaceEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mutation_revision: Option<String>,
    pub path: String,
    pub name: String,
    pub kind: WorkspaceEntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<DateTime<Utc>>,
    pub ignored: bool,
    pub read_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceEntryKind {
    File,
    Directory,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchWorkspaceFilesRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub query: String,
    #[serde(default)]
    pub include_ignored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileSearchMatch {
    pub path: String,
    pub name: String,
    pub kind: WorkspaceEntryKind,
    pub score: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchWorkspaceContentRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_file_limit: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceContentMatch {
    pub path: String,
    pub line: u64,
    pub column: u64,
    pub preview: String,
    pub ranges: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceContentSearchResult {
    pub matches: Vec<WorkspaceContentMatch>,
    pub truncated: bool,
    pub indexing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmWorkspaceSearchRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceSearchIndexState {
    Building,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WarmWorkspaceSearchResult {
    pub state: WorkspaceSearchIndexState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadWorkspaceFileRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub path: String,
}

pub const MAX_WORKSPACE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
pub const WORKSPACE_IMAGE_CHUNK_BYTES: usize = 384 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadWorkspaceImageRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub path: String,
    pub expected_checkout_id: String,
    pub offset: usize,
    pub expected_content_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceImageChunk {
    pub checkout_id: String,
    pub content_hash: String,
    pub mime_type: String,
    pub data: String,
    pub next_offset: usize,
    pub size: usize,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileText {
    pub checkout_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<DateTime<Utc>>,
    pub encoding: WorkspaceTextEncoding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_ending: Option<WorkspaceLineEnding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_reason: Option<WorkspaceReadOnlyReason>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceTextEncoding {
    Utf8,
    Utf8Bom,
    Binary,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceLineEnding {
    Lf,
    Crlf,
    Mixed,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceReadOnlyReason {
    Binary,
    UnsupportedEncoding,
    MixedLineEndings,
    Symlink,
    TooLarge,
    PermissionDenied,
    NotRegularFile,
    OutsideWorkspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteWorkspaceFileRequest {
    pub expected_checkout_id: String,
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub path: String,
    pub text: String,
    pub expected_content_hash: String,
    pub encoding: WorkspaceWritableEncoding,
    pub line_ending: WorkspaceWritableLineEnding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceWritableEncoding {
    Utf8,
    Utf8Bom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceWritableLineEnding {
    Lf,
    Crlf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum WriteWorkspaceFileOutcome {
    #[serde(rename_all = "camelCase")]
    Written { file: WorkspaceFileWriteResult },
    #[serde(rename_all = "camelCase")]
    Conflict {
        reason: WorkspaceFileConflictReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_content_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_modified_at: Option<DateTime<Utc>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileWriteResult {
    pub path: String,
    pub content_hash: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceFileConflictReason {
    Changed,
    Deleted,
    Replaced,
    NotRegularFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchWorkspaceFilesRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileChanges {
    pub sequence: u64,
    pub resync_required: bool,
    pub changes: Vec<WorkspaceFileChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFileChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub kind: WorkspaceFileChangeKind,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceFileChangeKind {
    Created,
    Modified,
    Removed,
    Renamed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffFileSummary {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    #[serde(default)]
    pub binary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GitFileState {
    Unchanged,
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Unmerged,
    Untracked,
    TypeChanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileStatus {
    pub path: String,
    pub old_path: Option<String>,
    pub index: GitFileState,
    pub worktree: GitFileState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutGitStatus {
    pub checkout_id: String,
    pub device_id: String,
    pub revision: String,
    pub complete: bool,
    pub files: Vec<GitFileStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceGitStatusFrame {
    pub status: Option<CheckoutGitStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiff {
    pub checkout_id: String,
    pub device_id: String,
    pub cwd: String,
    pub patch: String,
    pub files: Vec<DiffFileSummary>,
    pub additions: u32,
    pub deletions: u32,
    pub truncated: bool,
    pub checksum: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestMergeability {
    Mergeable,
    Conflicting,
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestSummary {
    pub provider: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ChangeRequestState,
    pub base_ref: String,
    pub head_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signals: Option<ChangeRequestSignals>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestSignals {
    pub review_decision: ChangeRequestReviewDecision,
    pub review_requested_of_viewer: Option<bool>,
    pub ci: crate::change_request_assessment::CiState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeRequestFilter {
    #[default]
    Authored,
    All,
    Reviewing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeRequestListItem {
    pub provider: String,
    #[serde(default)]
    pub author: ChangeRequestActor,
    pub repository: String,
    #[serde(default)]
    pub head_ref_oid: String,
    #[serde(default)]
    pub ci: crate::change_request_assessment::ChangeRequestCi,
    #[serde(default)]
    pub viewer_did_author: Option<bool>,
    #[serde(default)]
    pub viewer_review_requested: Option<bool>,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ChangeRequestState,
    pub is_draft: bool,
    #[serde(default)]
    pub review_decision: ChangeRequestReviewDecision,
    pub additions: u64,
    pub deletions: u64,
    pub mergeability: ChangeRequestMergeability,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestPage {
    pub items: Vec<ChangeRequestListItem>,
    pub next_cursor: Option<String>,
    pub total_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestDetail {
    pub title: String,
    pub body: String,
    pub url: String,
    pub number: u64,
    pub author: ChangeRequestActor,
    pub base_ref_name: String,
    pub base_ref_oid: String,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    pub ci: crate::change_request_assessment::ChangeRequestCi,
    pub viewer_did_author: Option<bool>,
    pub viewer_review_requested: Option<bool>,
    pub state: String,
    pub is_draft: bool,
    pub review_decision: String,
    pub mergeable: String,
    pub additions: u64,
    pub deletions: u64,
    pub comments: Vec<ChangeRequestComment>,
    pub reviews: Vec<ChangeRequestComment>,
    pub review_threads: Option<Vec<ChangeRequestReviewThread>>,
    pub files: Vec<ChangeRequestFile>,
    pub status_check_rollup: Vec<ChangeRequestCheck>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer_login: Option<String>,
}

impl ChangeRequestDetail {
    pub fn activity_comments(&self) -> impl Iterator<Item = &ChangeRequestComment> {
        self.comments.iter().chain(&self.reviews).chain(
            self.review_threads
                .iter()
                .flatten()
                .flat_map(|thread| &thread.comments),
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestReviewThread {
    pub id: String,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub path: String,
    pub line: Option<u64>,
    pub start_line: Option<u64>,
    pub original_line: Option<u64>,
    pub original_start_line: Option<u64>,
    pub diff_side: String,
    pub start_diff_side: Option<String>,
    pub comments: Vec<ChangeRequestComment>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestActor {
    pub login: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestComment {
    pub id: String,
    pub url: String,
    pub reply_to: Option<ChangeRequestCommentReference>,
    pub viewer_did_author: bool,
    pub author: ChangeRequestActor,
    pub body: String,
    pub state: String,
    pub created_at: String,
    pub submitted_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestCommentReference {
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestFile {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChangeRequestCheck {
    pub name: String,
    pub context: String,
    pub status: String,
    pub conclusion: String,
    pub state: String,
    pub details_url: String,
    pub target_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutChangeRequestStatus {
    pub checkout_id: String,
    pub device_id: String,
    pub cwd: String,
    pub branch: String,
    pub change_request: Option<ChangeRequestSummary>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetCheckoutFileDiffTextRequest {
    pub checkout_id: String,
    pub cwd: String,
    pub path: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    pub diff_checksum: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutFileDiffText {
    pub diff_checksum: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_content_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_content_hash: Option<String>,
    pub binary: bool,
    pub truncated: bool,
    #[serde(default)]
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfile {
    pub id: String,
    pub email: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OrgPolicies {
    pub allow_whole_org_share: bool,
    pub allow_local_host_drivers: bool,
    pub allow_local_vault_leases: bool,
    pub default_local_approval_owner_only: bool,
    pub org_cloud_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_cloud_member_monthly_credit_cap: Option<u64>,
}

impl Default for OrgPolicies {
    fn default() -> Self {
        Self {
            allow_whole_org_share: true,
            allow_local_host_drivers: true,
            allow_local_vault_leases: false,
            default_local_approval_owner_only: true,
            org_cloud_enabled: false,
            org_cloud_member_monthly_credit_cap: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Organization-scoped feature flags sent explicitly by Edge (`edge/src/org-features.ts`).
///
/// Wire contract note:
/// - Modern Edge always emits all four boolean fields explicitly and enforces them
///   fail-closed on the server (`false` when env vars are unset outside `AUTH_MODE=dev`).
/// - Rust's [`Default`] intentionally defaults omitted fields to `true` for backwards
///   compatibility with older Edge responses that omitted the `features` object and for
///   local demo mode. Call [`OrgFeatures::all_disabled`] when fail-closed defaults are desired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgFeatures {
    #[serde(default = "default_true")]
    pub multiplayer: bool,
    #[serde(default = "default_true")]
    pub driving: bool,
    #[serde(default = "default_true")]
    pub org_cloud: bool,
    #[serde(default = "default_true")]
    pub org_catalog: bool,
}

impl OrgFeatures {
    /// Fail-closed feature set matching Edge's production unset-env default.
    pub const fn all_disabled() -> Self {
        Self {
            multiplayer: false,
            driving: false,
            org_cloud: false,
            org_catalog: false,
        }
    }

    /// Normalize invariants matching `edge/src/org-features.ts` (`driving` requires `multiplayer`).
    pub const fn normalized(self) -> Self {
        Self {
            multiplayer: self.multiplayer,
            driving: self.multiplayer && self.driving,
            org_cloud: self.org_cloud,
            org_catalog: self.org_catalog,
        }
    }
}

impl Default for OrgFeatures {
    fn default() -> Self {
        Self {
            multiplayer: true,
            driving: true,
            org_cloud: true,
            org_catalog: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PendingInvitation {
    pub id: String,
    pub organization_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgLeaveError {
    LastAdmin,
    SoleMember,
    Busy,
    Forbidden,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AuthState {
    SignedOut,
    NeedsOrganization {
        user: UserProfile,
    },
    #[serde(rename_all = "camelCase")]
    SignedIn {
        user: UserProfile,
        org_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccount {
    pub id: String,
    pub harness: HarnessId,
    pub email: Option<String>,
    pub plan_label: Option<String>,
    pub active: bool,
    #[serde(default)]
    pub usage_windows: Vec<AgentUsageWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_fetched_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_reset_credits: Option<CodexResetCredits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_kind: Option<AgentAuthKind>,
    #[serde(default)]
    pub switchable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexResetCredits {
    pub available_count: u64,
    pub credits: Vec<CodexResetCredit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexResetCredit {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexResetOutcome {
    pub outcome: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentAuthKind {
    Oauth,
    ApiKey,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccountsSnapshot {
    pub accounts: Vec<AgentAccount>,
    pub warnings: Vec<AgentAccountWarning>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccountWarning {
    pub harness: HarnessId,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLoginStart {
    pub login_id: String,
    pub url: String,
    pub mode: AgentLoginMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentLoginMode {
    PasteCode,
    Browser,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLoginPoll {
    pub status: AgentLoginStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentLoginStatus {
    Pending,
    Done,
    Error,
}

pub const CURSOR_USAGE_CURSOR: &str = "Cursor";
pub const CURSOR_USAGE_GROK: &str = "Grok";
pub const CURSOR_USAGE_OTHER: &str = "Other";

pub const ANTIGRAVITY_USAGE_GEMINI: &str = "Gemini";
pub const ANTIGRAVITY_USAGE_OTHER: &str = "Claude & GPT";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageWindow {
    pub label: String,
    pub used_fraction: f32,
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProjectActionIcon {
    Play,
    Test,
    Lint,
    Configure,
    Build,
    Debug,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAction {
    pub id: String,
    pub name: String,
    pub command: String,
    pub icon: ProjectActionIcon,
    pub run_on_worktree_create: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectActionDraft {
    pub name: String,
    pub command: String,
    pub icon: ProjectActionIcon,
    #[serde(default)]
    pub run_on_worktree_create: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectActionsSnapshot {
    pub space_id: String,
    pub actions: Vec<ProjectAction>,
    pub importable_actions: Vec<ProjectActionDraft>,
    pub project_file_issue: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectActionRun {
    pub action_id: String,
    pub action_name: String,
    pub terminal: TerminalSession,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorktreeOutcome {
    #[serde(flatten)]
    pub worktree: Worktree,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_action: Option<ProjectActionRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSession {
    pub id: String,
    pub cwd: String,
    pub shell: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_replies: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalStatus {
    pub busy: bool,
    pub exited: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalEvent {
    Data { seq: u64, data: String },
    #[serde(rename_all = "camelCase")]
    Exit {
        seq: u64,
        exit_code: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub upload_id: String,
    pub file_name: String,
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldSendStatus {
    pub id: String,
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub queue_row: bool,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingMessage {
    pub id: String,
    pub chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub prompt: String,
    pub issued_by: String,
    pub sent_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connectivity {
    pub state: ConnectivityState,
    #[serde(default)]
    pub retry_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
    #[serde(default)]
    pub chats: Vec<ChatConnectivity>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectivityState {
    #[default]
    Disabled,
    Offline,
    Reconnecting,
    Connected,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatSyncState {
    Local,
    Waiting,
    Connecting,
    Synced,
    Offline,
    StorageError,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatConnectivity {
    pub chat_id: String,
    #[serde(default)]
    pub sync_state: ChatSyncState,
    pub connected: bool,
    #[serde(default)]
    pub delivery_live: bool,
    #[serde(default)]
    pub pending_pushes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionHostKind {
    Local,
    PersonalCloud,
    OrgCloud,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShareRole {
    Owner,
    Driver,
    Viewer,
    #[default]
    #[serde(other)]
    Unknown,
}

impl ShareRole {
    pub fn can_drive(self) -> bool {
        matches!(self, Self::Owner | Self::Driver)
    }

    pub fn is_read_only(self) -> bool {
        !self.can_drive()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrgShareRole {
    #[default]
    None,
    Viewer,
    Driver,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShareMember {
    pub user_id: String,
    pub role: ShareRole,
    pub invited_by: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ShareSummary {
    pub chat_id: String,
    pub root_chat_id: String,
    pub org_id: String,
    pub owner_user_id: String,
    pub host_device_id: String,
    pub host_kind: SessionHostKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub title: String,
    pub org_role: OrgShareRole,
    pub local_terminal_opt_in: bool,
    pub local_write_opt_in: bool,
    pub owner_only_approvals: bool,
    pub frozen: bool,
    #[serde(default)]
    pub archived: bool,
    pub acl_version: u64,
    pub updated_at: i64,
    pub role: ShareRole,
    pub members: Vec<ShareMember>,
    #[serde(default)]
    pub supports_control_grants: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_driven_reason: Option<String>,
}

impl ShareSummary {
    pub fn effective_role(&self, current_user_id: Option<&str>) -> ShareRole {
        if self.role != ShareRole::Unknown {
            return self.role;
        }
        if let Some(uid) = current_user_id {
            if self.owner_user_id == uid {
                return ShareRole::Owner;
            }
            if let Some(member) = self.members.iter().find(|m| m.user_id == uid) {
                return member.role;
            }
        }
        match self.org_role {
            OrgShareRole::Driver => ShareRole::Driver,
            OrgShareRole::Viewer => ShareRole::Viewer,
            OrgShareRole::None | OrgShareRole::Unknown => ShareRole::Unknown,
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.frozen || self.archived || self.role.is_read_only()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SharedChatItem {
    pub chat_id: String,
    pub root_chat_id: String,
    pub org_id: String,
    pub title: String,
    pub owner_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_avatar: Option<String>,
    pub host_device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_device_name: Option<String>,
    pub host_kind: SessionHostKind,
    pub role: ShareRole,
    pub org_role: OrgShareRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub frozen: bool,
    #[serde(default)]
    pub archived: bool,
    pub local_terminal_opt_in: bool,
    pub local_write_opt_in: bool,
    pub owner_only_approvals: bool,
    pub acl_version: u64,
    pub last_activity_at: i64,
    pub member_count: u32,
}

impl SharedChatItem {
    pub fn from_share(
        share: &ShareSummary,
        current_user_id: Option<&str>,
        host_device_name: Option<String>,
    ) -> Self {
        let role = share.effective_role(current_user_id);
        Self {
            chat_id: share.chat_id.clone(),
            root_chat_id: share.root_chat_id.clone(),
            org_id: share.org_id.clone(),
            title: share.title.clone(),
            owner_user_id: share.owner_user_id.clone(),
            owner_name: None,
            owner_avatar: None,
            host_device_id: share.host_device_id.clone(),
            host_device_name,
            host_kind: share.host_kind,
            role,
            org_role: share.org_role,
            space_id: share.space_id.clone(),
            repo_id: share.repo_id.clone(),
            github_repo: share.github_repo.clone(),
            branch: share.branch.clone(),
            status: None,
            frozen: share.frozen,
            archived: share.archived,
            local_terminal_opt_in: share.local_terminal_opt_in,
            local_write_opt_in: share.local_write_opt_in,
            owner_only_approvals: share.owner_only_approvals,
            acl_version: share.acl_version,
            last_activity_at: share.updated_at,
            member_count: share.members.len() as u32,
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.frozen || self.archived || self.role.is_read_only()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubscriptionState {
    #[default]
    Loading,
    Ready,
    Disconnected,
    Failed,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SharesFeedSnapshot {
    pub state: SubscriptionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub shares: Vec<ShareSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PresenceFeedSnapshot {
    pub state: SubscriptionState,
    pub chat_id: String,
    pub presence: Vec<PresenceMember>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommentsFeedSnapshot {
    pub state: SubscriptionState,
    pub chat_id: String,
    pub comments: Vec<SessionComment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommentDiffSide {
    Old,
    New,
    Context,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CommentAnchor {
    #[serde(rename_all = "camelCase")]
    Message {
        message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_offset: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_offset: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Code {
        file_path: String,
        start_line: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_line: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Diff {
        file_path: String,
        start_line: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_line: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side: Option<CommentDiffSide>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hunk_header: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Preview {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
}

fn deserialize_optional_anchor<'de, D>(deserializer: D) -> Result<Option<CommentAnchor>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(value) = raw else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    Ok(serde_json::from_value::<CommentAnchor>(value).ok())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionComment {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev_seq: Option<u64>,
    pub id: String,
    pub chat_id: String,
    pub author_user_id: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    pub mentions: Vec<String>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_anchor"
    )]
    pub anchor: Option<CommentAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopened_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_request_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_result_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReactionsFeedSnapshot {
    pub state: SubscriptionState,
    pub chat_id: String,
    pub reactions: Vec<MessageReaction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MessageReaction {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev_seq: Option<u64>,
    pub chat_id: String,
    pub message_id: String,
    pub user_id: String,
    pub emoji: String,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_at: Option<i64>,
}

impl MessageReaction {
    pub fn watermark(&self) -> u64 {
        self.rev_seq.unwrap_or(self.seq)
    }

    pub fn key(&self) -> (String, String, String) {
        (
            self.message_id.clone(),
            self.user_id.clone(),
            self.emoji.clone(),
        )
    }
}

/// Monotonically merges an incoming `MessageReaction` against an existing cached
/// entry keyed by `(message_id, user_id, emoji)`. Rejects stale snapshots/events,
/// prefers tombstones on equal watermarks, and drops identical duplicates.
pub fn merge_message_reaction(
    existing: Option<&MessageReaction>,
    incoming: MessageReaction,
) -> Option<MessageReaction> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.removed_at.is_some() && incoming.removed_at.is_none() {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    #[default]
    Open,
    Accepted,
    Declined,
    Applied,
}

impl ProposalStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::Applied => "applied",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProposalChange {
    #[serde(rename_all = "camelCase")]
    Diff {
        id: String,
        file_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hunk_header: Option<String>,
        diff_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        added: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        removed: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    Note {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        content: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SessionProposal {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev_seq: Option<u64>,
    pub id: String,
    pub chat_id: String,
    pub author_user_id: String,
    pub title: String,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_head_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub changes: Vec<ProposalChange>,
    pub status: ProposalStatus,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_request_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_result_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<i64>,
}

impl SessionProposal {
    pub fn watermark(&self) -> u64 {
        self.rev_seq.unwrap_or(self.seq)
    }
}

/// Monotonically merges an incoming `SessionProposal` against an existing cached
/// entry keyed by `id`. Rejects stale snapshots/events (`incoming.watermark() <
/// existing.watermark()`), prefers `Applied` on equal watermarks, and drops
/// identical duplicates.
pub fn merge_session_proposal(
    existing: Option<&SessionProposal>,
    incoming: SessionProposal,
) -> Option<SessionProposal> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.status == ProposalStatus::Applied
                && incoming.status != ProposalStatus::Applied
            {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct QueuedProposalApply {
    pub proposal_id: String,
    pub expected_rev_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_room_head_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewed_conflict_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewed_conflict_proposal_ids: Vec<String>,
    #[serde(default)]
    pub acknowledge_stale: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProposalsFeedSnapshot {
    pub state: SubscriptionState,
    pub chat_id: String,
    pub proposals: Vec<SessionProposal>,
    pub current_room_head_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlGrantScope {
    #[default]
    OneTurn,
    FifteenMinutes,
    Session,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlGrantStatus {
    #[default]
    Pending,
    Approved,
    Declined,
    Revoked,
    Expired,
    #[serde(other)]
    Unknown,
}

impl ControlGrantStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Declined | Self::Revoked | Self::Expired)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlGrantExpireReason {
    TurnConsumed,
    TimeElapsed,
    Superseded,
    ShareFrozen,
    ShareArchived,
    ShareDeleted,
    RoleChanged,
    MembershipRevoked,
    PolicyDenied,
    HostIncompatible,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ControlGrant {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev_seq: Option<u64>,
    pub id: String,
    pub chat_id: String,
    pub requester_user_id: String,
    pub scope: ControlGrantScope,
    pub status: ControlGrantStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u64>,
    #[serde(default)]
    pub used_turns: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_command_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_reason: Option<ControlGrantExpireReason>,
}

impl ControlGrant {
    pub fn watermark(&self) -> u64 {
        self.rev_seq.unwrap_or(self.seq)
    }

    pub fn is_active_at(&self, now_ms: i64) -> bool {
        if self.status != ControlGrantStatus::Approved {
            return false;
        }
        if let Some(exp) = self.expires_at
            && exp <= now_ms
        {
            return false;
        }
        if let Some(max_turns) = self.max_turns
            && self.used_turns >= max_turns
        {
            return false;
        }
        true
    }
}

/// Monotonically merges an incoming `ControlGrant` against an existing cached
/// entry keyed by `id`. Rejects stale updates (`incoming.watermark() <
/// existing.watermark()`), preserves terminal states on equal watermarks, and
/// ignores identical duplicates.
pub fn merge_control_grant(
    existing: Option<&ControlGrant>,
    incoming: ControlGrant,
) -> Option<ControlGrant> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.status.is_terminal() && !incoming.status.is_terminal() {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ControlGrantsFeedSnapshot {
    pub state: SubscriptionState,
    pub chat_id: String,
    pub grants: Vec<ControlGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_grant: Option<ControlGrant>,
    #[serde(default)]
    pub supports_control_grants: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ControlCommandAuthResult {
    pub allowed: bool,
    #[serde(default)]
    pub status_code: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ShareRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_scope: Option<ControlGrantScope>,
    #[serde(default)]
    pub consumed: bool,
    #[serde(default)]
    pub idempotent: bool,
    #[serde(default)]
    pub owner_only_approvals: bool,
    #[serde(default)]
    pub allow_file_write: bool,
    #[serde(default)]
    pub allow_terminal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<ControlGrant>,
}

impl SessionComment {
    /// Returns the revision watermark (`rev_seq` for edits/deletes, falling back to `seq`).
    pub fn watermark(&self) -> u64 {
        self.rev_seq.unwrap_or(self.seq)
    }
}

/// Monotonically merges an incoming `SessionComment` against an existing cached
/// entry. Rejects stale snapshots/events (`incoming.watermark() < existing.watermark()`),
/// preserves tombstones at equal watermarks, and ignores identical duplicates.
pub fn merge_session_comment(
    existing: Option<&SessionComment>,
    incoming: SessionComment,
) -> Option<SessionComment> {
    if let Some(existing) = existing {
        let incoming_wm = incoming.watermark();
        let existing_wm = existing.watermark();
        if incoming_wm < existing_wm {
            return None;
        }
        if incoming_wm == existing_wm {
            if existing.deleted_at.is_some() && incoming.deleted_at.is_none() {
                return None;
            }
            if existing == &incoming {
                return None;
            }
        }
    }
    Some(incoming)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceState {
    Viewing,
    Typing,
    Commenting,
    Left,
    #[default]
    #[serde(other)]
    Unknown,
}

impl PresenceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewing => "viewing",
            Self::Typing => "typing",
            Self::Commenting => "commenting",
            Self::Left => "left",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceViewportKind {
    #[default]
    Message,
    Diff,
    Preview,
    Code,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PresenceViewport {
    pub kind: PresenceViewportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresencePointerKind {
    #[default]
    Preview,
    Diff,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PresenceNormalizedRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PresencePointer {
    pub kind: PresencePointerKind,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtarget: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<PresenceNormalizedRect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub expires_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PresenceMember {
    pub user_id: String,
    pub device_id: String,
    pub state: PresenceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ShareRole>,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<PresenceViewport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<PresencePointer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_door: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing_draft: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct OrgNotification {
    pub id: String,
    pub recipient_user_id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    pub actor_user_id: String,
    pub payload: serde_json::Value,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationCursor {
    pub before_created_at: i64,
    pub before_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InboxNotificationsPage {
    pub notifications: Vec<OrgNotification>,
    pub unread_count: u64,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<NotificationCursor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NotificationsSyncEvent {
    pub unread_count: u64,
    #[serde(default)]
    pub read_ids: Vec<String>,
    #[serde(default)]
    pub read_all: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_chat_id: Option<String>,
    #[serde(default)]
    pub cleared_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_to_created_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatVisitCursor {
    pub chat_id: String,
    pub user_id: String,
    pub last_visited_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_id: Option<String>,
    pub last_comment_seq: u64,
    pub last_reaction_seq: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct InboxFeedSnapshot {
    pub state: SubscriptionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub notifications: Vec<OrgNotification>,
    pub unread_count: u64,
    pub visits: Vec<ChatVisitCursor>,
    #[serde(default)]
    pub sync_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<NotificationsSyncEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SharedPeerGrant {
    pub user_id: String,
    pub org_id: String,
    pub chat_id: String,
    pub root_chat_id: String,
    pub space_id: Option<String>,
    pub role: ShareRole,
    pub host_kind: SessionHostKind,
    pub allow_file_write: bool,
    pub allow_terminal: bool,
    pub owner_only_approvals: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_grant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_device_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandAuthorKind {
    Run,
    Steer,
    HumanOnly,
    Other,
}

impl CommandAuthorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Steer => "steer",
            Self::HumanOnly => "human_only",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommandAuthor {
    pub command_id: String,
    pub author_user_id: String,
    pub role: ShareRole,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_kind: Option<CommandAuthorKind>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ForkOrigin {
    pub source_chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_message_id: Option<String>,
    pub forked_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_head_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ForkTarget {
    #[serde(rename_all = "camelCase")]
    LocalSpace {
        space_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default)]
        create_worktree: bool,
    },
    #[serde(rename_all = "camelCase")]
    Cloud {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default)]
        scope: crate::CloudScope,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkChatParams {
    pub source_chat_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_message_id: Option<String>,
    pub target: ForkTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkChatResult {
    pub chat_id: String,
    pub chat: Chat,
    pub forked_from: ForkOrigin,
    pub copied_messages: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn outside_workspace_reads_round_trip_without_breaking_older_reasons() {
        let reason = WorkspaceReadOnlyReason::OutsideWorkspace;
        assert_eq!(serde_json::to_value(reason).unwrap(), "outsideWorkspace");
        assert_eq!(
            serde_json::from_value::<WorkspaceReadOnlyReason>(serde_json::json!("symlink"))
                .unwrap(),
            WorkspaceReadOnlyReason::Symlink,
            "older peers keep parsing every reason they knew"
        );
    }

    #[test]
    fn legacy_chat_connectivity_has_no_live_delivery_proof() {
        let chat: ChatConnectivity = serde_json::from_value(serde_json::json!({
            "chatId": "remote",
            "connected": true,
            "syncState": "synced"
        }))
        .unwrap();
        assert!(!chat.delivery_live);
        let mut live = chat;
        live.delivery_live = true;
        assert_eq!(serde_json::to_value(live).unwrap()["deliveryLive"], true);
    }

    #[test]
    fn checkout_change_request_status_round_trips_all_states_as_camel_case() {
        for (state, encoded_state) in [
            (ChangeRequestState::Open, "open"),
            (ChangeRequestState::Closed, "closed"),
            (ChangeRequestState::Merged, "merged"),
        ] {
            let status = CheckoutChangeRequestStatus {
                checkout_id: "checkout-1".into(),
                device_id: "device-1".into(),
                cwd: "/repo".into(),
                branch: "feature/change".into(),
                change_request: Some(ChangeRequestSummary {
                    provider: "github".into(),
                    number: 90,
                    title: "Model checkout change request status".into(),
                    url: "https://github.com/acme/zeron/pull/90".into(),
                    state,
                    base_ref: "main".into(),
                    head_ref: "feature/change".into(),
                    signals: None,
                }),
                updated_at: Utc.with_ymd_and_hms(2026, 8, 15, 12, 30, 0).unwrap(),
            };

            let value = serde_json::to_value(&status).unwrap();
            assert_eq!(value["checkoutId"], "checkout-1");
            assert_eq!(value["deviceId"], "device-1");
            assert_eq!(value["changeRequest"]["state"], encoded_state);
            assert_eq!(value["changeRequest"]["baseRef"], "main");
            assert_eq!(value["changeRequest"]["headRef"], "feature/change");
            assert_eq!(
                serde_json::from_value::<CheckoutChangeRequestStatus>(value).unwrap(),
                status
            );
        }
    }

    #[test]
    fn change_request_list_item_round_trips_all_states_as_camel_case() {
        for (state, encoded_state) in [
            (ChangeRequestState::Open, "open"),
            (ChangeRequestState::Closed, "closed"),
            (ChangeRequestState::Merged, "merged"),
        ] {
            let item = ChangeRequestListItem {
                provider: "github".into(),
                author: Default::default(),
                head_ref_oid: String::new(),
                ci: Default::default(),
                viewer_did_author: None,
                viewer_review_requested: None,
                repository: "private-owner/private-repo".into(),
                number: 123,
                title: "Add pull request dashboard".into(),
                url: "https://github.com/private-owner/private-repo/pull/123".into(),
                state,
                is_draft: true,
                review_decision: ChangeRequestReviewDecision::ChangesRequested,
                additions: 42,
                deletions: 7,
                mergeability: ChangeRequestMergeability::Conflicting,
                created_at: Utc.with_ymd_and_hms(2026, 8, 10, 9, 30, 0).unwrap(),
                updated_at: Utc.with_ymd_and_hms(2026, 8, 19, 12, 0, 0).unwrap(),
            };

            let value = serde_json::to_value(&item).unwrap();
            assert_eq!(value["repository"], "private-owner/private-repo");
            assert_eq!(value["state"], encoded_state);
            assert_eq!(value["isDraft"], true);
            assert_eq!(value["reviewDecision"], "changesRequested");
            assert_eq!(value["additions"], 42);
            assert_eq!(value["deletions"], 7);
            assert_eq!(value["mergeability"], "conflicting");
            assert_eq!(value["createdAt"], "2026-08-10T09:30:00Z");
            assert_eq!(value["updatedAt"], "2026-08-19T12:00:00Z");
            assert!(value.get("baseRef").is_none());
            assert!(value.get("headRef").is_none());
            assert_eq!(
                serde_json::from_value::<ChangeRequestListItem>(value).unwrap(),
                item
            );
        }
    }

    #[test]
    fn change_request_mergeability_round_trips_all_states() {
        for (state, encoded) in [
            (ChangeRequestMergeability::Mergeable, "mergeable"),
            (ChangeRequestMergeability::Conflicting, "conflicting"),
            (ChangeRequestMergeability::Unknown, "unknown"),
        ] {
            let value = serde_json::to_value(state).unwrap();
            assert_eq!(value, encoded);
            assert_eq!(
                serde_json::from_value::<ChangeRequestMergeability>(value).unwrap(),
                state
            );
        }
    }

    #[test]
    fn change_request_review_decision_round_trips_and_defaults_when_absent() {
        for (decision, encoded) in [
            (ChangeRequestReviewDecision::Approved, "approved"),
            (
                ChangeRequestReviewDecision::ChangesRequested,
                "changesRequested",
            ),
            (
                ChangeRequestReviewDecision::ReviewRequired,
                "reviewRequired",
            ),
            (ChangeRequestReviewDecision::Unknown, "unknown"),
        ] {
            let value = serde_json::to_value(decision).unwrap();
            assert_eq!(value, encoded);
            assert_eq!(
                serde_json::from_value::<ChangeRequestReviewDecision>(value).unwrap(),
                decision
            );
        }

        let mut value = serde_json::to_value(ChangeRequestListItem {
            provider: "github".into(),
            author: Default::default(),
            head_ref_oid: String::new(),
            ci: Default::default(),
            viewer_did_author: None,
            viewer_review_requested: None,
            repository: "acme/zeron".into(),
            number: 1,
            title: "No decision".into(),
            url: "https://github.com/acme/zeron/pull/1".into(),
            state: ChangeRequestState::Open,
            is_draft: false,
            review_decision: ChangeRequestReviewDecision::Approved,
            additions: 1,
            deletions: 0,
            mergeability: ChangeRequestMergeability::Mergeable,
            created_at: Utc.with_ymd_and_hms(2026, 8, 10, 9, 30, 0).unwrap(),
            updated_at: Utc.with_ymd_and_hms(2026, 8, 19, 12, 0, 0).unwrap(),
        })
        .unwrap();
        value.as_object_mut().unwrap().remove("reviewDecision");
        assert_eq!(
            serde_json::from_value::<ChangeRequestListItem>(value)
                .unwrap()
                .review_decision,
            ChangeRequestReviewDecision::Unknown
        );
    }

    #[test]
    fn checkout_file_diff_text_contract_is_camel_case() {
        let request = GetCheckoutFileDiffTextRequest {
            checkout_id: "checkout".into(),
            cwd: "/repo".into(),
            path: "src/lib.rs".into(),
            mode: "branch".into(),
            base_ref: Some("main".into()),
            chat_id: None,
            commit_sha: Some("deadbeef".into()),
            diff_checksum: "abc".into(),
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["checkoutId"], "checkout");
        assert_eq!(value["diffChecksum"], "abc");
        assert_eq!(value["commitSha"], "deadbeef");
        assert_eq!(
            serde_json::from_value::<GetCheckoutFileDiffTextRequest>(value).unwrap(),
            request
        );
    }

    #[test]
    fn create_worktree_outcome_accepts_legacy_reply_and_stays_flattened() {
        let legacy = serde_json::json!({
            "repoPath": "/repo",
            "path": "/worktree",
            "branch": "zeron/branch",
            "name": "branch",
            "checkoutId": "checkout",
        });
        let outcome: CreateWorktreeOutcome = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(outcome.worktree.path, "/worktree");
        assert!(outcome.setup_action.is_none());
        assert!(outcome.setup_error.is_none());

        let encoded = serde_json::to_value(outcome).unwrap();
        assert_eq!(encoded["path"], legacy["path"]);
        assert!(encoded.get("worktree").is_none());
        assert!(encoded.get("setupAction").is_none());
        assert!(encoded.get("setupError").is_none());
        assert!(serde_json::from_value::<Worktree>(encoded).is_ok());
    }

    #[test]
    fn workspace_file_requests_flatten_target_and_omit_options() {
        let request = ListWorkspaceDirectoryRequest {
            target: WorkspaceTarget {
                chat_id: Some("chat-1".into()),
                space_id: None,
                checkout_path: None,
            },
            directory: "src/日本語".into(),
            include_ignored: false,
            cursor: None,
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "chatId": "chat-1",
                "directory": "src/日本語",
                "includeIgnored": false,
            })
        );
        assert_eq!(
            serde_json::from_value::<ListWorkspaceDirectoryRequest>(value).unwrap(),
            request
        );

        let requests = [
            serde_json::to_value(SearchWorkspaceFilesRequest {
                target: request.target.clone(),
                query: "main".into(),
                include_ignored: false,
                limit: None,
            })
            .unwrap(),
            serde_json::to_value(ReadWorkspaceFileRequest {
                target: request.target.clone(),
                path: "src/main.rs".into(),
            })
            .unwrap(),
            serde_json::to_value(WatchWorkspaceFilesRequest {
                target: request.target,
            })
            .unwrap(),
        ];
        assert!(requests.iter().all(|value| value["chatId"] == "chat-1"));
    }

    #[test]
    fn warm_workspace_search_flattens_its_target() {
        let request: WarmWorkspaceSearchRequest =
            serde_json::from_value(serde_json::json!({ "chatId": "chat-1", "pin": true })).unwrap();
        assert_eq!(request.target.chat_id.as_deref(), Some("chat-1"));
        assert_eq!(
            serde_json::to_value(WarmWorkspaceSearchResult {
                state: WorkspaceSearchIndexState::Building,
            })
            .unwrap(),
            serde_json::json!({ "state": "building" })
        );
    }

    #[test]
    fn workspace_write_outcomes_have_stable_tags() {
        let written = WriteWorkspaceFileOutcome::Written {
            file: WorkspaceFileWriteResult {
                path: "src/emoji-🛰️.rs".into(),
                content_hash: "hash-2".into(),
                size: 12,
                modified_at: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&written).unwrap(),
            serde_json::json!({
                "status": "written",
                "file": {
                    "path": "src/emoji-🛰️.rs",
                    "contentHash": "hash-2",
                    "size": 12,
                }
            })
        );
        assert_eq!(
            serde_json::from_value::<WriteWorkspaceFileOutcome>(
                serde_json::to_value(&written).unwrap()
            )
            .unwrap(),
            written
        );

        let conflict = WriteWorkspaceFileOutcome::Conflict {
            reason: WorkspaceFileConflictReason::Changed,
            current_content_hash: Some("hash-3".into()),
            current_modified_at: None,
        };
        assert_eq!(
            serde_json::to_value(&conflict).unwrap(),
            serde_json::json!({
                "status": "conflict",
                "reason": "changed",
                "currentContentHash": "hash-3",
            })
        );
    }

    #[test]
    fn workspace_file_change_contract_is_camel_case() {
        let changes = WorkspaceFileChanges {
            sequence: 4,
            resync_required: false,
            changes: vec![WorkspaceFileChange {
                operation_id: None,
                kind: WorkspaceFileChangeKind::Renamed,
                path: "src/new.rs".into(),
                old_path: Some("src/old.rs".into()),
            }],
        };
        let value = serde_json::to_value(&changes).unwrap();
        assert_eq!(value["resyncRequired"], false);
        assert_eq!(value["changes"][0]["kind"], "renamed");
        assert_eq!(value["changes"][0]["oldPath"], "src/old.rs");
        assert_eq!(
            serde_json::from_value::<WorkspaceFileChanges>(value).unwrap(),
            changes
        );
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMutationCapabilities {
    #[serde(default)]
    pub move_entry: bool,
    #[serde(default)]
    pub delete_entry: bool,
    #[serde(default)]
    pub create_entry: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkspaceEntryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub operation_id: String,
    pub expected_checkout_id: String,
    pub path: String,
    pub kind: WorkspaceEntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveWorkspaceEntryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub operation_id: String,
    pub expected_checkout_id: String,
    pub source_path: String,
    pub destination_path: String,
    pub expected_source_revision: String,
    pub expected_kind: WorkspaceEntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteWorkspaceEntryRequest {
    #[serde(flatten)]
    pub target: WorkspaceTarget,
    pub operation_id: String,
    pub expected_checkout_id: String,
    pub path: String,
    pub expected_source_revision: String,
    pub expected_kind: WorkspaceEntryKind,
    pub recursive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum WorkspaceMutationOutcome {
    #[serde(rename_all = "camelCase")]
    Applied {
        operation_id: String,
        checkout_id: String,
        change: WorkspaceFileChange,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entry: Option<WorkspaceEntry>,
    },
    #[serde(rename_all = "camelCase")]
    Rejected {
        operation_id: String,
        reason: WorkspaceMutationRejection,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceMutationRejection {
    InvalidPath,
    WorkspaceChanged,
    SourceMissing,
    SourceChanged,
    DestinationExists,
    InvalidDestination,
    PermissionDenied,
    Unsupported,
    Busy,
    PartialFailure,
}

#[cfg(test)]
mod mutation_contract_tests {
    use super::*;
    #[test]
    fn old_peers_remain_readable_without_mutation_support() {
        let page: WorkspaceDirectoryPage = serde_json::from_value(serde_json::json!({
            "directory":"", "entries":[{"path":"a", "name":"a", "kind":"file", "ignored":false, "readOnly":false}],
            "truncated":false
        })).unwrap();
        assert_eq!(page.checkout_id, None);
        assert_eq!(page.mutation_capabilities, None);
        assert_eq!(page.entries[0].mutation_revision, None);
        let change: WorkspaceFileChange =
            serde_json::from_value(serde_json::json!({"kind":"removed", "path":"a"})).unwrap();
        assert_eq!(change.operation_id, None);
    }
    #[test]
    fn mutation_requests_and_outcomes_round_trip() {
        let request = serde_json::json!({"chatId":"chat", "operationId":"op", "expectedCheckoutId":"checkout", "sourcePath":"a", "destinationPath":"b", "expectedSourceRevision":"rev", "expectedKind":"file"});
        let decoded: MoveWorkspaceEntryRequest = serde_json::from_value(request.clone()).unwrap();
        let encoded = serde_json::to_value(decoded).unwrap();
        for (key, value) in request.as_object().unwrap() {
            assert_eq!(&encoded[key], value);
        }
        let delete: DeleteWorkspaceEntryRequest = serde_json::from_value(serde_json::json!({"chatId":"chat", "operationId":"op", "expectedCheckoutId":"checkout", "path":"a", "expectedSourceRevision":"rev", "expectedKind":"directory", "recursive":true})).unwrap();
        assert_eq!(
            serde_json::from_value::<DeleteWorkspaceEntryRequest>(
                serde_json::to_value(&delete).unwrap()
            )
            .unwrap(),
            delete
        );
        let create: CreateWorkspaceEntryRequest = serde_json::from_value(serde_json::json!({"spaceId":"space", "operationId":"op", "expectedCheckoutId":"checkout", "path":"src/new.rs", "kind":"file"})).unwrap();
        assert_eq!(create.kind, WorkspaceEntryKind::File);
        assert_eq!(
            serde_json::from_value::<CreateWorkspaceEntryRequest>(
                serde_json::to_value(&create).unwrap()
            )
            .unwrap(),
            create
        );
        let outcome = WorkspaceMutationOutcome::Rejected {
            operation_id: "op".into(),
            reason: WorkspaceMutationRejection::DestinationExists,
            message: "Destination exists".into(),
        };
        assert_eq!(
            serde_json::from_value::<WorkspaceMutationOutcome>(
                serde_json::to_value(&outcome).unwrap()
            )
            .unwrap(),
            outcome
        );
        assert!(
            serde_json::from_value::<WorkspaceMutationRejection>(serde_json::json!("overwrite"))
                .is_err()
        );
    }
}

#[cfg(test)]
mod space_icon_tests {
    use super::SpaceIcon;

    fn icon(emoji: Option<&str>, image: Option<&str>, hue: Option<&str>) -> SpaceIcon {
        SpaceIcon { emoji: emoji.map(Into::into), image: image.map(Into::into), hue: hue.map(Into::into) }
    }

    #[test]
    fn a_space_icon_is_trimmed_checked_and_empty_is_none() {
        assert_eq!(icon(Some(" 🚀 "), None, Some("violet")).normalized(), Ok(Some(icon(Some("🚀"), None, Some("violet")))));
        assert_eq!(icon(Some("  "), Some(""), None).normalized(), Ok(None));
        assert_eq!(icon(None, Some("https://e.test/auth/avatars/a"), None).normalized(), Ok(Some(icon(None, Some("https://e.test/auth/avatars/a"), None))));
        assert!(icon(Some("👩🏽\u{200d}👩🏽\u{200d}👧🏽"), None, None).normalized().is_ok());
        assert_eq!(icon(Some(&"x".repeat(65)), None, None).normalized(), Err("emoji"));
        assert_eq!(icon(Some("a\nb"), None, None).normalized(), Err("emoji"));
        assert_eq!(icon(None, Some("http://e.test/a.png"), None).normalized(), Err("image"));
        assert_eq!(icon(None, Some("file:///etc/passwd"), None).normalized(), Err("image"));
        assert_eq!(icon(None, None, Some("Violet")).normalized(), Err("hue"));
        assert_eq!(icon(Some("🚀"), Some("https://e.test/a"), None).normalized(), Err("both"));
        assert_eq!(icon(None, None, Some("amber")).normalized(), Ok(Some(icon(None, None, Some("amber")))));
    }
}

#[cfg(test)]
mod child_kind_tests {
    use super::{Chat, ChildKind};

    fn row(extra: serde_json::Value) -> serde_json::Value {
        let mut row = serde_json::json!({
            "id": "c", "deviceId": "d", "title": null, "archived": false, "cwd": null,
            "branch": null, "checkoutId": null, "config": null, "lastMessagePreview": null,
            "lastMessageAt": null, "createdAt": "2026-11-03T10:00:00Z", "parentChatId": "p"
        });
        for (k, v) in extra.as_object().unwrap() {
            row[k] = v.clone();
        }
        row
    }

    #[test]
    fn a_child_kind_round_trips_and_an_unknown_one_costs_only_itself() {
        let chat: Chat = serde_json::from_value(row(serde_json::json!({ "childKind": "subagent" }))).unwrap();
        assert_eq!(chat.child_kind, Some(ChildKind::Subagent));
        assert_eq!(serde_json::to_value(&chat).unwrap()["childKind"], "subagent");
        let side: Chat = serde_json::from_value(row(serde_json::json!({ "childKind": "side" }))).unwrap();
        assert_eq!(side.child_kind, Some(ChildKind::Side));
        for extra in [serde_json::json!({ "childKind": "orbit" }), serde_json::json!({ "childKind": 3 }), serde_json::json!({})] {
            let chat: Chat = serde_json::from_value(row(extra)).unwrap();
            assert_eq!(chat.child_kind, None);
            assert!(serde_json::to_value(&chat).unwrap().get("childKind").is_none());
        }
    }
}

#[cfg(test)]
mod org_policy_tests {
    use super::*;

    #[test]
    fn org_policies_defaults_and_preserves_backwards_compatibility() {
        let empty: OrgPolicies = serde_json::from_str("{}").unwrap();
        assert_eq!(
            empty,
            OrgPolicies {
                allow_whole_org_share: true,
                allow_local_host_drivers: true,
                allow_local_vault_leases: false,
                default_local_approval_owner_only: true,
                org_cloud_enabled: false,
                org_cloud_member_monthly_credit_cap: None,
            }
        );

        let partial: OrgPolicies = serde_json::from_value(serde_json::json!({
            "orgCloudEnabled": true,
            "orgCloudMemberMonthlyCreditCap": 5000
        }))
        .unwrap();
        assert!(partial.allow_whole_org_share);
        assert!(partial.allow_local_host_drivers);
        assert!(!partial.allow_local_vault_leases);
        assert!(partial.default_local_approval_owner_only);
        assert!(partial.org_cloud_enabled);
        assert_eq!(partial.org_cloud_member_monthly_credit_cap, Some(5000));

        let encoded = serde_json::to_value(&empty).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({
                "allowWholeOrgShare": true,
                "allowLocalHostDrivers": true,
                "allowLocalVaultLeases": false,
                "defaultLocalApprovalOwnerOnly": true,
                "orgCloudEnabled": false,
            })
        );
    }

    #[test]
    fn org_features_defaults_and_serde_compat() {
        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct Envelope {
            features: OrgFeatures,
        }

        // Missing `features` field on older Edge responses defaults all flags to true.
        let omitted: Envelope = serde_json::from_str("{}").unwrap();
        assert_eq!(
            omitted.features,
            OrgFeatures {
                multiplayer: true,
                driving: true,
                org_cloud: true,
                org_catalog: true,
            }
        );

        let empty: OrgFeatures = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, OrgFeatures::default());

        let partial: OrgFeatures =
            serde_json::from_value(serde_json::json!({ "driving": false })).unwrap();
        assert_eq!(
            partial,
            OrgFeatures {
                multiplayer: true,
                driving: false,
                org_cloud: true,
                org_catalog: true,
            }
        );

        let explicit = OrgFeatures {
            multiplayer: false,
            driving: false,
            org_cloud: true,
            org_catalog: false,
        };
        let json = serde_json::to_value(&explicit).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "multiplayer": false,
                "driving": false,
                "orgCloud": true,
                "orgCatalog": false,
            })
        );
        assert_eq!(
            serde_json::from_value::<OrgFeatures>(json).unwrap(),
            explicit
        );
        assert_eq!(
            OrgFeatures::all_disabled(),
            OrgFeatures {
                multiplayer: false,
                driving: false,
                org_cloud: false,
                org_catalog: false,
            }
        );
        assert_eq!(
            (OrgFeatures {
                multiplayer: false,
                driving: true,
                org_cloud: true,
                org_catalog: true,
            })
            .normalized(),
            OrgFeatures {
                multiplayer: false,
                driving: false,
                org_cloud: true,
                org_catalog: true,
            }
        );
    }

    #[test]
    fn merge_session_comment_is_monotonic_and_tombstone_wins_ties() {
        let base = SessionComment {
            seq: 2,
            rev_seq: None,
            id: "c-2".into(),
            chat_id: "chat-1".into(),
            author_user_id: "u-1".into(),
            body: "initial".into(),
            reply_to_message_id: None,
            mentions: vec![],
            created_at: 100,
            edited_at: None,
            deleted_at: None,
            ..Default::default()
        };
        assert_eq!(merge_session_comment(None, base.clone()), Some(base.clone()));
        assert_eq!(merge_session_comment(Some(&base), base.clone()), None);

        let edited = SessionComment {
            rev_seq: Some(4),
            body: "edited".into(),
            edited_at: Some(200),
            ..base.clone()
        };
        assert_eq!(
            merge_session_comment(Some(&base), edited.clone()),
            Some(edited.clone())
        );
        // Out-of-order older snapshot must not overwrite newer edit.
        assert_eq!(merge_session_comment(Some(&edited), base.clone()), None);

        let deleted = SessionComment {
            rev_seq: Some(5),
            body: String::new(),
            deleted_at: Some(300),
            ..base.clone()
        };
        assert_eq!(
            merge_session_comment(Some(&edited), deleted.clone()),
            Some(deleted.clone())
        );
        // Stale edit/snapshot must not resurrect deleted note.
        assert_eq!(merge_session_comment(Some(&deleted), edited), None);
        assert_eq!(merge_session_comment(Some(&deleted), base.clone()), None);

        // Equal watermark: tombstone beats non-deleted, and non-deleted cannot overwrite tombstone.
        let same_wm_live = SessionComment {
            rev_seq: Some(5),
            body: "resurrected".into(),
            deleted_at: None,
            ..base.clone()
        };
        assert_eq!(merge_session_comment(Some(&deleted), same_wm_live.clone()), None);
        assert_eq!(
            merge_session_comment(Some(&same_wm_live), deleted.clone()),
            Some(deleted.clone())
        );
        assert_eq!(
            merge_session_comment(Some(&deleted), deleted.clone()),
            None
        );
    }

    #[test]
    fn pending_invitation_and_leave_error_round_trip() {
        let invite: PendingInvitation = serde_json::from_value(serde_json::json!({
            "id": "inv_1",
            "organizationId": "org_1",
            "organizationName": "Acme",
            "role": "member"
        }))
        .unwrap();
        assert_eq!(invite.id, "inv_1");
        assert_eq!(invite.organization_id, "org_1");
        assert_eq!(invite.organization_name.as_deref(), Some("Acme"));
        assert_eq!(invite.email, None);

        assert_eq!(
            serde_json::from_str::<OrgLeaveError>(r#""last_admin""#).unwrap(),
            OrgLeaveError::LastAdmin
        );
        assert_eq!(
            serde_json::from_str::<OrgLeaveError>(r#""sole_member""#).unwrap(),
            OrgLeaveError::SoleMember
        );
        assert_eq!(
            serde_json::from_str::<OrgLeaveError>(r#""future_error""#).unwrap(),
            OrgLeaveError::Other
        );
    }

    #[test]
    fn milestone2_multiplayer_entities_round_trip_and_handle_unknown_variants() {
        let share = ShareSummary {
            chat_id: "chat-1".to_string(),
            root_chat_id: "chat-1".to_string(),
            org_id: "org-1".to_string(),
            owner_user_id: "user-1".to_string(),
            host_device_id: "dev-1".to_string(),
            host_kind: SessionHostKind::PersonalCloud,
            space_id: Some("space-1".to_string()),
            repo_id: None,
            github_repo: Some("zeron/core".to_string()),
            branch: Some("main".to_string()),
            title: "Multiplayer test".to_string(),
            org_role: OrgShareRole::Driver,
            local_terminal_opt_in: true,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 3,
            updated_at: 1_700_000_000_000,
            role: ShareRole::Owner,
            members: vec![ShareMember {
                user_id: "user-2".to_string(),
                role: ShareRole::Viewer,
                invited_by: "user-1".to_string(),
                created_at: 1_700_000_000_000,
            }],
            supports_control_grants: true,
            owner_driven_reason: None,
        };
        let encoded = serde_json::to_value(&share).unwrap();
        assert_eq!(encoded["chatId"], "chat-1");
        assert_eq!(encoded["hostKind"], "personal_cloud");
        assert_eq!(encoded["orgRole"], "driver");
        assert_eq!(encoded["role"], "owner");
        assert!(encoded.get("repoId").is_none());
        assert!(encoded.get("ownerDrivenReason").is_none());
        let decoded: ShareSummary = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, share);
        assert!(!decoded.is_read_only());

        // ownerDrivenReason round-trips cleanly when present and defaults to None when absent or null.
        let mut owner_driven = share.clone();
        owner_driven.owner_driven_reason = Some("antigravity_consumer_oauth".to_string());
        let od_encoded = serde_json::to_value(&owner_driven).unwrap();
        assert_eq!(od_encoded["ownerDrivenReason"], "antigravity_consumer_oauth");
        let od_decoded: ShareSummary = serde_json::from_value(od_encoded).unwrap();
        assert_eq!(od_decoded, owner_driven);
        let od_null: ShareSummary = serde_json::from_value(serde_json::json!({
            "chatId": "chat-null",
            "ownerDrivenReason": null
        }))
        .unwrap();
        assert_eq!(od_null.owner_driven_reason, None);

        // Additive safety & unknown enum variants
        let partial: ShareSummary = serde_json::from_value(serde_json::json!({
            "chatId": "chat-2",
            "hostKind": "future_cloud",
            "orgRole": "maintainer",
            "role": "auditor",
            "futureField": 123
        }))
        .unwrap();
        assert_eq!(partial.chat_id, "chat-2");
        assert!(!partial.supports_control_grants, "legacy shares without supportsControlGrants must fail closed");
        assert_eq!(partial.host_kind, SessionHostKind::Unknown);
        assert_eq!(partial.org_role, OrgShareRole::Unknown);
        assert_eq!(partial.role, ShareRole::Unknown);
        assert!(!partial.archived);
        assert!(partial.is_read_only());

        // Archived shares serialize camelCase `archived` and force is_read_only() == true
        let mut archived_share = share.clone();
        archived_share.archived = true;
        let archived_json = serde_json::to_value(&archived_share).unwrap();
        assert_eq!(archived_json["archived"], true);
        let archived_decoded: ShareSummary = serde_json::from_value(archived_json).unwrap();
        assert!(archived_decoded.archived);
        assert!(archived_decoded.is_read_only());
        let archived_item = SharedChatItem::from_share(&archived_decoded, Some("user-1"), None);
        assert!(archived_item.archived);
        assert!(archived_item.is_read_only());

        // ControlGrantExpireReason::ShareArchived wire format
        assert_eq!(
            serde_json::to_value(ControlGrantExpireReason::ShareArchived).unwrap(),
            serde_json::json!("share_archived")
        );
        assert_eq!(
            serde_json::from_value::<ControlGrantExpireReason>(serde_json::json!("share_archived"))
                .unwrap(),
            ControlGrantExpireReason::ShareArchived
        );

        let comment = SessionComment {
            seq: 7,
            rev_seq: None,
            id: "c-1".to_string(),
            chat_id: "chat-1".to_string(),
            author_user_id: "user-2".to_string(),
            body: "looks good".to_string(),
            reply_to_message_id: Some("msg-9".to_string()),
            mentions: vec!["user-1".to_string()],
            created_at: 1_700_000_001_000,
            edited_at: None,
            deleted_at: None,
            ..Default::default()
        };
        assert_eq!(comment.watermark(), 7);
        let comment_json = serde_json::to_value(&comment).unwrap();
        assert_eq!(comment_json["replyToMessageId"], "msg-9");
        assert!(comment_json.get("editedAt").is_none());
        assert!(comment_json.get("revSeq").is_none());
        let comment_decoded: SessionComment = serde_json::from_value(comment_json).unwrap();
        assert_eq!(comment_decoded, comment);

        let edited_comment: SessionComment = serde_json::from_value(serde_json::json!({
            "seq": 7,
            "revSeq": 12,
            "id": "c-1",
            "chatId": "chat-1",
            "authorUserId": "user-2",
            "body": "edited body",
            "mentions": [],
            "createdAt": 1_700_000_001_000i64,
            "editedAt": 1_700_000_009_000i64,
        }))
        .unwrap();
        assert_eq!(edited_comment.rev_seq, Some(12));
        assert_eq!(edited_comment.watermark(), 12);
        let edited_json = serde_json::to_value(&edited_comment).unwrap();
        assert_eq!(edited_json["revSeq"], 12);

        // SubscriptionState & feed snapshot envelopes
        assert_eq!(
            serde_json::to_value(SubscriptionState::Loading).unwrap(),
            serde_json::json!("loading")
        );
        assert_eq!(
            serde_json::to_value(SubscriptionState::Ready).unwrap(),
            serde_json::json!("ready")
        );
        assert_eq!(
            serde_json::to_value(SubscriptionState::Disconnected).unwrap(),
            serde_json::json!("disconnected")
        );
        assert_eq!(
            serde_json::to_value(SubscriptionState::Failed).unwrap(),
            serde_json::json!("failed")
        );
        assert_eq!(
            serde_json::from_value::<SubscriptionState>(serde_json::json!("future_state")).unwrap(),
            SubscriptionState::Unknown
        );

        let shares_feed = SharesFeedSnapshot {
            state: SubscriptionState::Ready,
            org_id: Some("org-1".into()),
            shares: vec![share.clone()],
            error: None,
        };
        let shares_feed_json = serde_json::to_value(&shares_feed).unwrap();
        assert_eq!(shares_feed_json["state"], "ready");
        assert_eq!(shares_feed_json["orgId"], "org-1");
        assert!(shares_feed_json.get("error").is_none());
        assert_eq!(
            serde_json::from_value::<SharesFeedSnapshot>(shares_feed_json).unwrap(),
            shares_feed
        );
        let partial_shares_feed: SharesFeedSnapshot =
            serde_json::from_value(serde_json::json!({ "state": "disconnected", "error": "net" }))
                .unwrap();
        assert_eq!(partial_shares_feed.state, SubscriptionState::Disconnected);
        assert_eq!(partial_shares_feed.org_id, None);
        assert!(partial_shares_feed.shares.is_empty());
        assert_eq!(partial_shares_feed.error.as_deref(), Some("net"));

        let presence_feed = PresenceFeedSnapshot {
            state: SubscriptionState::Loading,
            chat_id: "chat-1".into(),
            presence: Vec::new(),
            error: None,
        };
        let presence_feed_json = serde_json::to_value(&presence_feed).unwrap();
        assert_eq!(presence_feed_json["state"], "loading");
        assert_eq!(presence_feed_json["chatId"], "chat-1");
        assert_eq!(
            serde_json::from_value::<PresenceFeedSnapshot>(presence_feed_json).unwrap(),
            presence_feed
        );

        let comments_feed = CommentsFeedSnapshot {
            state: SubscriptionState::Failed,
            chat_id: "chat-1".into(),
            comments: vec![edited_comment],
            error: Some("forbidden".into()),
        };
        let comments_feed_json = serde_json::to_value(&comments_feed).unwrap();
        assert_eq!(comments_feed_json["state"], "failed");
        assert_eq!(comments_feed_json["chatId"], "chat-1");
        assert_eq!(comments_feed_json["error"], "forbidden");
        assert_eq!(comments_feed_json["comments"][0]["revSeq"], 12);
        assert_eq!(
            serde_json::from_value::<CommentsFeedSnapshot>(comments_feed_json).unwrap(),
            comments_feed
        );

        let presence = PresenceMember {
            user_id: "user-2".to_string(),
            device_id: "dev-2".to_string(),
            state: PresenceState::Commenting,
            role: Some(ShareRole::Driver),
            updated_at: 1_700_000_002_000,
            viewport: None,
            pointer: None,
            open_door: None,
            typing_draft: None,
        };
        let presence_json = serde_json::to_value(&presence).unwrap();
        assert_eq!(presence_json["state"], "commenting");
        let presence_decoded: PresenceMember = serde_json::from_value(presence_json).unwrap();
        assert_eq!(presence_decoded, presence);

        let unknown_presence: PresenceMember = serde_json::from_value(serde_json::json!({
            "userId": "user-3",
            "deviceId": "dev-3",
            "state": "screen_sharing",
            "updatedAt": 1
        }))
        .unwrap();
        assert_eq!(unknown_presence.state, PresenceState::Unknown);
        assert_eq!(unknown_presence.role, None);

        let notification = OrgNotification {
            id: "n-1".to_string(),
            recipient_user_id: "user-1".to_string(),
            kind: "comment_mention".to_string(),
            chat_id: Some("chat-1".to_string()),
            actor_user_id: "user-2".to_string(),
            payload: serde_json::json!({ "commentId": "c-1" }),
            created_at: 1_700_000_003_000,
            read_at: None,
        };
        let notif_json = serde_json::to_value(&notification).unwrap();
        assert_eq!(notif_json["recipientUserId"], "user-1");
        assert!(notif_json.get("readAt").is_none());
        let notif_decoded: OrgNotification = serde_json::from_value(notif_json).unwrap();
        assert_eq!(notif_decoded, notification);
    }

    #[test]
    fn shared_peer_grant_command_author_and_fork_contracts_round_trip() {
        let grant = SharedPeerGrant {
            user_id: "u-driver".into(),
            org_id: "org-1".into(),
            chat_id: "chat-child".into(),
            root_chat_id: "chat-root".into(),
            space_id: Some("space-1".into()),
            role: ShareRole::Driver,
            host_kind: SessionHostKind::OrgCloud,
            allow_file_write: true,
            allow_terminal: false,
            owner_only_approvals: true,
            ..Default::default()
        };
        let grant_json = serde_json::to_value(&grant).unwrap();
        assert_eq!(
            grant_json,
            serde_json::json!({
                "userId": "u-driver",
                "orgId": "org-1",
                "chatId": "chat-child",
                "rootChatId": "chat-root",
                "spaceId": "space-1",
                "role": "driver",
                "hostKind": "org_cloud",
                "allowFileWrite": true,
                "allowTerminal": false,
                "ownerOnlyApprovals": true,
            })
        );
        assert_eq!(serde_json::from_value::<SharedPeerGrant>(grant_json).unwrap(), grant);

        let temp_grant = SharedPeerGrant {
            control_grant_id: Some("cgrant-42".into()),
            expires_at: Some(1_700_000_900_000),
            host_device_id: Some("org-cloud-dev-1".into()),
            ..grant.clone()
        };
        let temp_json = serde_json::to_value(&temp_grant).unwrap();
        assert_eq!(temp_json["controlGrantId"], "cgrant-42");
        assert_eq!(temp_json["expiresAt"], 1_700_000_900_000i64);
        assert_eq!(temp_json["hostDeviceId"], "org-cloud-dev-1");
        assert_eq!(
            serde_json::from_value::<SharedPeerGrant>(temp_json).unwrap(),
            temp_grant
        );

        let partial_grant: SharedPeerGrant = serde_json::from_value(serde_json::json!({
            "userId": "u-1",
            "role": "owner",
            "hostKind": "local",
        }))
        .unwrap();
        assert_eq!(partial_grant.space_id, None);
        assert_eq!(partial_grant.role, ShareRole::Owner);
        assert_eq!(partial_grant.host_kind, SessionHostKind::Local);
        assert!(!partial_grant.allow_file_write);
        assert!(!partial_grant.allow_terminal);
        assert!(!partial_grant.owner_only_approvals);
        assert_eq!(partial_grant.control_grant_id, None);
        assert_eq!(partial_grant.expires_at, None);
        assert_eq!(partial_grant.host_device_id, None);

        let author = CommandAuthor {
            command_id: "cmd-1".into(),
            author_user_id: "u-driver".into(),
            role: ShareRole::Driver,
            created_at: 1_700_000_004_000,
            command_kind: Some(CommandAuthorKind::HumanOnly),
        };
        let author_json = serde_json::to_value(&author).unwrap();
        assert_eq!(author_json["commandId"], "cmd-1");
        assert_eq!(author_json["authorUserId"], "u-driver");
        assert_eq!(author_json["role"], "driver");
        assert_eq!(author_json["commandKind"], "human_only");
        assert_eq!(serde_json::from_value::<CommandAuthor>(author_json).unwrap(), author);

        let origin = ForkOrigin {
            source_chat_id: "chat-1".into(),
            at_message_id: Some("msg-5".into()),
            forked_at_ms: 1_700_000_005_000,
            forked_by_user_id: Some("u-driver".into()),
            base_head_seq: Some(42),
            base_branch: Some("main".into()),
        };
        let origin_json = serde_json::to_value(&origin).unwrap();
        assert_eq!(origin_json["sourceChatId"], "chat-1");
        assert_eq!(origin_json["atMessageId"], "msg-5");
        assert_eq!(origin_json["forkedAtMs"], 1_700_000_005_000i64);
        assert_eq!(origin_json["forkedByUserId"], "u-driver");
        assert_eq!(origin_json["baseHeadSeq"], 42);
        assert_eq!(origin_json["baseBranch"], "main");
        assert_eq!(serde_json::from_value::<ForkOrigin>(origin_json).unwrap(), origin);

        // Legacy ForkOrigin payloads without baseHeadSeq/baseBranch still deserialize cleanly.
        let legacy_origin: ForkOrigin = serde_json::from_value(serde_json::json!({
            "sourceChatId": "chat-1",
            "atMessageId": "msg-5",
            "forkedAtMs": 1_700_000_005_000i64,
            "forkedByUserId": "u-driver",
        }))
        .unwrap();
        assert_eq!(legacy_origin.base_head_seq, None);
        assert_eq!(legacy_origin.base_branch, None);

        // SessionProposal serde + monotonic merge check.
        let proposal = SessionProposal {
            seq: 1,
            rev_seq: Some(2),
            id: "prop-1".into(),
            chat_id: "chat-1".into(),
            author_user_id: "u-viewer".into(),
            title: "Fix retry backoff".into(),
            rationale: "Avoid thundering herd".into(),
            test_evidence: Some("cargo test retry_backoff: 4 passed".into()),
            base_message_id: Some("msg-5".into()),
            base_head_seq: Some(10),
            base_branch: Some("main".into()),
            changes: vec![
                ProposalChange::Diff {
                    id: "c1".into(),
                    file_path: "src/retry.rs".into(),
                    hunk_header: Some("@@ -1,2 +1,3 @@".into()),
                    diff_text: "+let delay = base * 2;".into(),
                    added: Some(1),
                    removed: Some(0),
                },
                ProposalChange::Note {
                    id: "c2".into(),
                    title: Some("Follow-up".into()),
                    content: "Keep default jitter".into(),
                },
            ],
            status: ProposalStatus::Accepted,
            created_at: 1_700_000_006_000,
            updated_at: 1_700_000_007_000,
            decided_at: Some(1_700_000_007_000),
            decided_by_user_id: Some("u-owner".into()),
            decision_note: Some("Looks good".into()),
            applied_request_message_id: None,
            applied_result_message_id: None,
            applied_by_user_id: None,
            applied_at: None,
        };
        let prop_json = serde_json::to_value(&proposal).unwrap();
        assert_eq!(prop_json["status"], "accepted");
        assert_eq!(prop_json["changes"][0]["kind"], "diff");
        assert_eq!(prop_json["changes"][0]["filePath"], "src/retry.rs");
        assert_eq!(prop_json["changes"][1]["kind"], "note");
        assert_eq!(serde_json::from_value::<SessionProposal>(prop_json).unwrap(), proposal);

        let mut stale = proposal.clone();
        stale.rev_seq = Some(1);
        stale.status = ProposalStatus::Open;
        assert!(merge_session_proposal(Some(&proposal), stale).is_none());
        assert!(merge_session_proposal(Some(&proposal), proposal.clone()).is_none());

        let mut newer = proposal.clone();
        newer.rev_seq = Some(3);
        newer.status = ProposalStatus::Applied;
        newer.applied_request_message_id = Some("m-req".into());
        assert_eq!(
            merge_session_proposal(Some(&proposal), newer.clone()),
            Some(newer)
        );

        let params = ForkChatParams {
            source_chat_id: "chat-1".into(),
            at_message_id: None,
            target: ForkTarget::LocalSpace {
                space_id: "space-2".into(),
                branch: Some("feat/fork".into()),
                create_worktree: true,
            },
            title: Some("Forked work".into()),
        };
        let params_json = serde_json::to_value(&params).unwrap();
        assert_eq!(
            params_json,
            serde_json::json!({
                "sourceChatId": "chat-1",
                "target": {
                    "kind": "localSpace",
                    "spaceId": "space-2",
                    "branch": "feat/fork",
                    "createWorktree": true,
                },
                "title": "Forked work",
            })
        );
        assert_eq!(serde_json::from_value::<ForkChatParams>(params_json).unwrap(), params);

        let cloud_target: ForkTarget = serde_json::from_value(serde_json::json!({
            "kind": "cloud",
            "repoUrl": "https://github.com/org/repo"
        }))
        .unwrap();
        assert_eq!(
            cloud_target,
            ForkTarget::Cloud {
                repo_url: Some("https://github.com/org/repo".into()),
                branch: None,
                scope: crate::CloudScope::Personal,
            }
        );
        let org_cloud_target: ForkTarget = serde_json::from_value(serde_json::json!({
            "kind": "cloud",
            "repoUrl": "https://github.com/org/repo",
            "branch": "main",
            "scope": "org"
        }))
        .unwrap();
        assert_eq!(
            org_cloud_target,
            ForkTarget::Cloud {
                repo_url: Some("https://github.com/org/repo".into()),
                branch: Some("main".into()),
                scope: crate::CloudScope::Org,
            }
        );
    }
}

#[cfg(test)]
mod cross_version_compat_tests {
    use chrono::Utc;
    use serde::Deserialize;

    #[test]
    fn all_m1_through_m6_entities_are_exported_at_crate_root() {
        let _: fn() -> (
            crate::ShareRole,
            crate::OrgShareRole,
            crate::SessionHostKind,
            crate::ShareSummary,
            crate::SharedChatItem,
            crate::SessionComment,
            crate::PresenceMember,
            crate::PresenceState,
            crate::OrgPolicies,
            crate::OrgCatalogItem,
            crate::OrgSigningKey,
            crate::ForkTarget,
            crate::ForkChatResult,
            crate::CloudScope,
            crate::SubscriptionState,
        ) = || {
            panic!("type-level export check only")
        };
    }

    #[test]
    fn legacy_payloads_missing_m1_to_m6_additive_fields_deserialize_with_defaults() {
        let chat: crate::Chat = serde_json::from_value(serde_json::json!({
            "id": "chat-legacy",
            "deviceId": "dev-1",
            "title": "Legacy chat",
            "archived": false,
            "cwd": "/repo",
            "branch": "main",
            "checkoutId": null,
            "config": null,
            "lastMessagePreview": null,
            "lastMessageAt": null,
            "createdAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(chat.id, "chat-legacy");
        assert_eq!(chat.room_gen, None);
        assert_eq!(chat.parent_chat_id, None);
        assert_eq!(chat.child_kind, None);
        assert_eq!(chat.sleep, None);
        assert_eq!(chat.source_context, None);

        let session: crate::Session = serde_json::from_value(serde_json::json!({
            "chatId": "chat-legacy",
            "deviceId": "dev-1",
            "status": "idle",
            "startedAt": null,
            "updatedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(session.running_subagents, 0);
        assert!(session.background_tasks.is_empty());
        assert!(session.waiting.is_none());
        assert!(!session.blocked_on_wait);
        assert!(session.last_turn_outcome.is_none());
        assert!(session.terminal_activity.is_none());

        let cloud_status: crate::CloudStatus = serde_json::from_value(serde_json::json!({
            "state": "ready",
            "available": true
        }))
        .unwrap();
        assert_eq!(cloud_status.scope, None);
        assert_eq!(cloud_status.org_cloud_enabled, None);
        assert_eq!(cloud_status.is_admin, None);
        assert_eq!(cloud_status.member_monthly_credits, None);
        assert_eq!(cloud_status.member_monthly_cap, None);

        let cloud_session: crate::CloudSession = serde_json::from_value(serde_json::json!({
            "chatId": "c1",
            "deviceId": "cloud-1",
            "spaceId": "s1",
            "state": "ready",
            "createdAt": 100
        }))
        .unwrap();
        assert_eq!(cloud_session.created_by_user_id, None);
        assert_eq!(cloud_session.scope, None);

        let engine_info: crate::EngineInfo = serde_json::from_value(serde_json::json!({
            "deviceId": "mac-1",
            "workspaceScope": "local"
        }))
        .unwrap();
        assert!(engine_info.capabilities.is_empty());
        assert_eq!(engine_info.cursor_sdk_version, None);
        assert_eq!(engine_info.build, None);

        let share: crate::ShareSummary = serde_json::from_value(serde_json::json!({
            "chatId": "c-shared",
            "ownerUserId": "u-owner",
            "hostDeviceId": "dev-host"
        }))
        .unwrap();
        assert_eq!(share.role, crate::ShareRole::Unknown);
        assert_eq!(share.org_role, crate::OrgShareRole::None);
        assert_eq!(share.host_kind, crate::SessionHostKind::Unknown);
        assert!(!share.frozen);
        assert!(share.is_read_only());

        let shared_item: crate::SharedChatItem = serde_json::from_value(serde_json::json!({
            "chatId": "c-shared",
            "title": "Shared"
        }))
        .unwrap();
        assert_eq!(shared_item.role, crate::ShareRole::Unknown);
        assert_eq!(shared_item.host_kind, crate::SessionHostKind::Unknown);
        assert!(shared_item.is_read_only());

        let comment: crate::SessionComment = serde_json::from_value(serde_json::json!({
            "seq": 1,
            "id": "cmt-1",
            "chatId": "c-shared",
            "authorUserId": "u1",
            "body": "note",
            "createdAt": 1000
        }))
        .unwrap();
        assert_eq!(comment.rev_seq, None);
        assert_eq!(comment.reply_to_message_id, None);
        assert!(comment.mentions.is_empty());
        assert_eq!(comment.edited_at, None);
        assert_eq!(comment.deleted_at, None);
    }

    #[test]
    fn current_payloads_with_all_m1_to_m6_fields_deserialize_into_older_client_structs() {
        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct LegacyChat {
            id: String,
            device_id: String,
            title: Option<String>,
            archived: bool,
            created_at: chrono::DateTime<Utc>,
        }

        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct LegacySession {
            chat_id: String,
            device_id: String,
            status: crate::SessionStatus,
        }

        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct LegacyCloudStatus {
            state: crate::CloudState,
            available: bool,
        }

        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct LegacyEngineInfo {
            device_id: String,
            workspace_scope: crate::WorkspaceScope,
        }

        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct LegacyShareSummary {
            chat_id: String,
            org_id: String,
            owner_user_id: String,
            title: String,
        }

        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct LegacySessionComment {
            seq: u64,
            id: String,
            author_user_id: String,
            body: String,
        }

        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(rename_all = "camelCase")]
        struct LegacyPresenceMember {
            user_id: String,
            device_id: String,
            updated_at: i64,
        }

        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(tag = "kind", rename_all = "camelCase")]
        enum LegacyForkTarget {
            #[serde(rename_all = "camelCase")]
            Cloud {
                repo_url: Option<String>,
                branch: Option<String>,
            },
        }

        let now = Utc::now();
        let current_chat = crate::Chat {
            id: "c1".into(),
            device_id: "org-cloud-1".into(),
            title: Some("Current chat".into()),
            archived: false,
            cwd: Some("/home/user/repo".into()),
            branch: Some("main".into()),
            checkout_id: Some("co-1".into()),
            source_context: Some(crate::ConversationSourceContext {
                checkout_id: "co-1".into(),
                repo_root: "/home/user/repo".into(),
                cwd: "/home/user/repo".into(),
                branch: "main".into(),
                head_sha: Some("abc".into()),
                observed_at: now,
            }),
            config: None,
            last_message_preview: Some("hi".into()),
            last_message_at: Some(now),
            created_at: now,
            harness_session_id: Some("hs-1".into()),
            harness_session_cwd: Some("/home/user/repo".into()),
            harness_session_harness: Some("codex".into()),
            space_id: Some("sp-1".into()),
            last_seen_at: Some(now),
            room_gen: Some(3),
            parent_chat_id: None,
            child_kind: Some(crate::ChildKind::Subagent),
            api_usage: None,
            kind: crate::ChatKind::Standard,
            navigator: None,
            sleep: Some(crate::ChatSleep {
                until: now,
                at: now,
                woke_at: Some(now),
            }),
        };
        let legacy_chat: LegacyChat =
            serde_json::from_value(serde_json::to_value(&current_chat).unwrap()).unwrap();
        assert_eq!(legacy_chat.id, "c1");
        assert_eq!(legacy_chat.device_id, "org-cloud-1");

        let current_session = crate::Session {
            last_turn_outcome: Some(crate::NativeTurnOutcome {
                status: crate::DoneStatus::Completed,
                finished_at: now,
                resumes: true,
            }),
            terminal_activity: None,
            last_completed_turn: Some("t1".into()),
            chat_id: "c1".into(),
            device_id: "org-cloud-1".into(),
            status: crate::SessionStatus::Working,
            started_at: Some(now),
            updated_at: now,
            running_subagents: 2,
            background_tasks: vec![crate::BackgroundTask {
                id: "bg1".into(),
                command: "cargo test".into(),
                description: Some("tests".into()),
                started_at: now,
            }],
            waiting: None,
            blocked_on_wait: true,
        };
        let legacy_session: LegacySession =
            serde_json::from_value(serde_json::to_value(&current_session).unwrap()).unwrap();
        assert_eq!(legacy_session.chat_id, "c1");
        assert_eq!(legacy_session.status, crate::SessionStatus::Working);

        let current_cloud = crate::CloudStatus {
            state: crate::CloudState::Ready,
            device_id: Some("org-cloud-1".into()),
            available: true,
            scope: Some(crate::CloudScope::Org),
            org_cloud_enabled: Some(true),
            is_admin: Some(true),
            member_monthly_credits: Some(25.0),
            member_monthly_cap: Some(100.0),
            ..Default::default()
        };
        let legacy_cloud: LegacyCloudStatus =
            serde_json::from_value(serde_json::to_value(&current_cloud).unwrap()).unwrap();
        assert!(legacy_cloud.available);
        assert_eq!(legacy_cloud.state, crate::CloudState::Ready);

        let current_engine = crate::EngineInfo {
            device_id: "dev-1".into(),
            workspace_scope: crate::WorkspaceScope::Synced,
            cursor_sdk_version: Some("1.0".into()),
            capabilities: crate::capabilities::current(),
            build: Some("build-123".into()),
        };
        let legacy_engine: LegacyEngineInfo =
            serde_json::from_value(serde_json::to_value(&current_engine).unwrap()).unwrap();
        assert_eq!(legacy_engine.device_id, "dev-1");

        let current_share = crate::ShareSummary {
            chat_id: "c-share".into(),
            root_chat_id: "c-root".into(),
            org_id: "org-1".into(),
            owner_user_id: "u-owner".into(),
            host_device_id: "org-cloud-1".into(),
            host_kind: crate::SessionHostKind::OrgCloud,
            space_id: Some("sp-1".into()),
            repo_id: Some("r-1".into()),
            github_repo: Some("acme/web".into()),
            branch: Some("main".into()),
            title: "Team Debug".into(),
            org_role: crate::OrgShareRole::Driver,
            local_terminal_opt_in: true,
            local_write_opt_in: true,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 5,
            updated_at: 1_700_000_000_000,
            role: crate::ShareRole::Driver,
            members: vec![crate::ShareMember {
                user_id: "u2".into(),
                role: crate::ShareRole::Viewer,
                invited_by: "u-owner".into(),
                created_at: 1_700_000_000_000,
            }],
            supports_control_grants: true,
            owner_driven_reason: Some("antigravity_consumer_oauth".into()),
        };
        let legacy_share: LegacyShareSummary =
            serde_json::from_value(serde_json::to_value(&current_share).unwrap()).unwrap();
        assert_eq!(legacy_share.chat_id, "c-share");
        assert_eq!(legacy_share.org_id, "org-1");

        // ControlGrant serde, active clock check, and monotonic merge check.
        let pending = crate::ControlGrant {
            seq: 1,
            rev_seq: Some(1),
            id: "cg-1".into(),
            chat_id: "c-share".into(),
            requester_user_id: "u2".into(),
            scope: crate::ControlGrantScope::FifteenMinutes,
            status: crate::ControlGrantStatus::Pending,
            reason: Some("Debug build".into()),
            created_at: 1000,
            updated_at: 1000,
            ..Default::default()
        };
        assert!(!pending.is_active_at(1500));
        let approved = crate::ControlGrant {
            rev_seq: Some(2),
            status: crate::ControlGrantStatus::Approved,
            expires_at: Some(2000),
            updated_at: 1500,
            ..pending.clone()
        };
        assert!(approved.is_active_at(1999));
        assert!(!approved.is_active_at(2000));
        assert!(crate::merge_control_grant(Some(&approved), pending).is_none());
        let revoked_same_wm = crate::ControlGrant {
            status: crate::ControlGrantStatus::Revoked,
            ..approved.clone()
        };
        assert!(crate::merge_control_grant(Some(&approved), revoked_same_wm.clone()).is_some());
        assert!(crate::merge_control_grant(Some(&revoked_same_wm), approved).is_none());

        let shared_item =
            crate::SharedChatItem::from_share(&current_share, Some("u2"), Some("Org Cloud".into()));
        assert_eq!(shared_item.role, crate::ShareRole::Driver);
        assert!(!shared_item.is_read_only());
        assert_eq!(shared_item.member_count, 1);

        let current_comment = crate::SessionComment {
            seq: 9,
            rev_seq: Some(11),
            id: "cmt-9".into(),
            chat_id: "c-share".into(),
            author_user_id: "u2".into(),
            body: "edited note".into(),
            reply_to_message_id: Some("msg-1".into()),
            mentions: vec!["u-owner".into()],
            created_at: 1_700_000_000_100,
            edited_at: Some(1_700_000_000_200),
            deleted_at: None,
            anchor: Some(crate::CommentAnchor::Code {
                file_path: "src/lib.rs".into(),
                start_line: 12,
                end_line: Some(15),
                revision: Some("rev-1".into()),
                excerpt: Some("fn verify()".into()),
            }),
            resolved_at: Some(1_700_000_000_300),
            resolved_by_user_id: Some("u-owner".into()),
            reopened_at: Some(1_700_000_000_350),
            reopened_by_user_id: Some("u-driver".into()),
            reviewed_request_message_id: Some("msg-req-1".into()),
            reviewed_result_message_id: Some("msg-res-1".into()),
            reviewed_by_user_id: Some("u-owner".into()),
            reviewed_at: Some(1_700_000_000_250),
        };
        let legacy_comment: LegacySessionComment =
            serde_json::from_value(serde_json::to_value(&current_comment).unwrap()).unwrap();
        assert_eq!(legacy_comment.id, "cmt-9");
        assert_eq!(legacy_comment.body, "edited note");

        // Unknown future anchor kind defaults cleanly to None without failing comment decode.
        let future_comment: crate::SessionComment = serde_json::from_value(serde_json::json!({
            "seq": 10,
            "id": "cmt-future",
            "chatId": "c-share",
            "authorUserId": "u2",
            "body": "future anchor",
            "mentions": [],
            "createdAt": 100,
            "anchor": { "kind": "canvas3d", "node": "mesh-1" }
        }))
        .unwrap();
        assert_eq!(future_comment.anchor, None);

        // Reactions monotonic merge handles add, remove, tie-break, reactivation, and dedup.
        let r1 = crate::MessageReaction {
            seq: 1,
            rev_seq: Some(1),
            chat_id: "c-share".into(),
            message_id: "m-1".into(),
            user_id: "u2".into(),
            emoji: "👍".into(),
            created_at: 100,
            removed_at: None,
        };
        assert_eq!(crate::merge_message_reaction(None, r1.clone()), Some(r1.clone()));
        assert_eq!(crate::merge_message_reaction(Some(&r1), r1.clone()), None);
        let r1_removed = crate::MessageReaction {
            rev_seq: Some(2),
            removed_at: Some(200),
            ..r1.clone()
        };
        assert_eq!(
            crate::merge_message_reaction(Some(&r1), r1_removed.clone()),
            Some(r1_removed.clone())
        );
        assert_eq!(crate::merge_message_reaction(Some(&r1_removed), r1.clone()), None);
        let r1_readded = crate::MessageReaction {
            rev_seq: Some(3),
            created_at: 300,
            removed_at: None,
            ..r1.clone()
        };
        assert_eq!(
            crate::merge_message_reaction(Some(&r1_removed), r1_readded.clone()),
            Some(r1_readded)
        );

        let current_presence = crate::PresenceMember {
            user_id: "u2".into(),
            device_id: "ios-2".into(),
            state: crate::PresenceState::Commenting,
            role: Some(crate::ShareRole::Driver),
            updated_at: 1_700_000_000_300,
            viewport: Some(crate::PresenceViewport {
                kind: crate::PresenceViewportKind::Preview,
                preview_id: Some("svc_web".into()),
                preview_path: Some("/settings".into()),
                revision: Some("started:1700000000".into()),
                seq: Some(4),
                updated_at: 1_700_000_000_300,
                ..crate::PresenceViewport::default()
            }),
            pointer: Some(crate::PresencePointer {
                kind: crate::PresencePointerKind::Preview,
                target_id: "svc_web".into(),
                subtarget: Some("/settings".into()),
                revision: Some("started:1700000000".into()),
                x: 0.4,
                y: 0.6,
                rect: Some(crate::PresenceNormalizedRect {
                    x: 0.35,
                    y: 0.55,
                    w: 0.2,
                    h: 0.1,
                }),
                label: Some("CTA".into()),
                seq: 7,
                expires_at: 1_700_000_004_800,
            }),
            open_door: None,
            typing_draft: None,
        };
        let legacy_presence: LegacyPresenceMember =
            serde_json::from_value(serde_json::to_value(&current_presence).unwrap()).unwrap();
        assert_eq!(legacy_presence.user_id, "u2");
        let older_payload: crate::PresenceMember = serde_json::from_value(serde_json::json!({
            "userId": "u3",
            "deviceId": "old-dev",
            "state": "viewing",
            "updatedAt": 123
        }))
        .unwrap();
        assert_eq!(older_payload.viewport, None);
        assert_eq!(older_payload.pointer, None);

        let current_fork = crate::ForkTarget::Cloud {
            repo_url: Some("https://github.com/acme/web".into()),
            branch: Some("main".into()),
            scope: crate::CloudScope::Org,
        };
        let legacy_fork: LegacyForkTarget =
            serde_json::from_value(serde_json::to_value(&current_fork).unwrap()).unwrap();
        assert_eq!(
            legacy_fork,
            LegacyForkTarget::Cloud {
                repo_url: Some("https://github.com/acme/web".into()),
                branch: Some("main".into()),
            }
        );
    }

    #[test]
    fn m3_inbox_page_sync_event_visit_cursor_and_snapshot_round_trip_with_defaults() {
        let minimal_page: crate::InboxNotificationsPage =
            serde_json::from_value(serde_json::json!({})).expect("defaults");
        assert!(minimal_page.notifications.is_empty());
        assert_eq!(minimal_page.unread_count, 0);
        assert!(!minimal_page.has_more);
        assert!(minimal_page.next_cursor.is_none());

        let page = crate::InboxNotificationsPage {
            notifications: vec![crate::OrgNotification {
                id: "n1".into(),
                recipient_user_id: "u1".into(),
                actor_user_id: "u2".into(),
                kind: "review_request".into(),
                chat_id: Some("c1".into()),
                payload: serde_json::json!({ "commentId": "cmt1" }),
                created_at: 1000,
                read_at: None,
            }],
            unread_count: 105,
            has_more: true,
            next_cursor: Some(crate::NotificationCursor {
                before_created_at: 1000,
                before_id: "n1".into(),
            }),
        };
        let encoded = serde_json::to_value(&page).unwrap();
        assert_eq!(encoded["unreadCount"], 105);
        assert_eq!(encoded["hasMore"], true);
        assert_eq!(encoded["nextCursor"]["beforeId"], "n1");
        let decoded: crate::InboxNotificationsPage = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, page);

        let visit = crate::ChatVisitCursor {
            chat_id: "c1".into(),
            user_id: "u1".into(),
            last_visited_at: 2000,
            last_message_id: Some("m9".into()),
            last_comment_seq: 4,
            last_reaction_seq: 2,
            updated_at: 2000,
        };
        let visit_decoded: crate::ChatVisitCursor =
            serde_json::from_value(serde_json::to_value(&visit).unwrap()).unwrap();
        assert_eq!(visit_decoded, visit);

        let snap: crate::InboxFeedSnapshot = serde_json::from_value(serde_json::json!({
            "state": "ready",
            "orgId": "org1",
            "unreadCount": 3,
            "visits": [serde_json::to_value(&visit).unwrap()]
        }))
        .unwrap();
        assert_eq!(snap.state, crate::SubscriptionState::Ready);
        assert_eq!(snap.unread_count, 3);
        assert_eq!(snap.visits.len(), 1);
    }
}
