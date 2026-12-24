use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{AccessMode, HarnessId, ReasoningLevel};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatKind {
    #[default]
    Standard,
    Navigator,
}

impl ChatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChatKind::Standard => "standard",
            ChatKind::Navigator => "navigator",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "standard" => Some(ChatKind::Standard),
            "navigator" => Some(ChatKind::Navigator),
            _ => None,
        }
    }

    pub fn is_standard(&self) -> bool {
        *self == ChatKind::Standard
    }
}

pub fn lenient_chat_kind<'de, D>(deserializer: D) -> Result<ChatKind, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(|v| v.as_str())
        .and_then(ChatKind::parse)
        .unwrap_or(ChatKind::Standard))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LandMode {
    #[default]
    Merge,
    Squash,
}

pub const NAVIGATOR_NAME_MAX_CHARS: usize = 48;

pub const NAVIGATOR_AVATARS: &[(&str, &str)] = &[
    ("navigator_agent_01_glacier_blue", "Glacier Blue"),
    ("navigator_agent_02_golden_amber", "Golden Amber"),
    ("navigator_agent_03_lime_mint", "Lime Mint"),
    ("navigator_agent_04_cyberpunk_violet", "Cyberpunk Violet"),
    ("navigator_agent_05_sakura_pink", "Sakura Pink"),
    ("navigator_agent_06_coral_sunset", "Coral Sunset"),
    ("navigator_agent_07_volcanic_ruby", "Volcanic Ruby"),
    ("navigator_agent_08_ocean_teal", "Ocean Teal"),
    ("navigator_agent_09_cyber_charcoal", "Cyber Charcoal"),
    ("navigator_agent_10_steampunk_bronze", "Steampunk Bronze"),
    ("navigator_agent_11_lavender_sky", "Lavender Sky"),
    ("navigator_agent_12_forest_moss", "Forest Moss"),
    ("navigator_agent_13_snow_white", "Snow White"),
    ("navigator_agent_14_cosmic_navy", "Cosmic Navy"),
    ("navigator_agent_15_autumn_amber", "Autumn Amber"),
    ("navigator_agent_16_matrix_green", "Matrix Green"),
];

/// Normalizes a custom Navigator name: trims surrounding whitespace, collapses runs of
/// whitespace/newlines/control characters to single ASCII spaces, truncates cleanly to
/// `NAVIGATOR_NAME_MAX_CHARS` Unicode scalar values (re-trimming any trailing space),
/// and returns `None` when empty.
pub fn normalize_navigator_name(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let mut out = String::new();
    let mut char_count = 0usize;
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() || ch.is_control() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if char_count + 1 >= NAVIGATOR_NAME_MAX_CHARS {
                break;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= NAVIGATOR_NAME_MAX_CHARS {
            break;
        }
        out.push(ch);
        char_count += 1;
    }
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Normalizes a Navigator accent hue into `0..360` degrees.
pub fn normalize_navigator_hue(raw: Option<u16>) -> Option<u16> {
    raw.map(|h| h % 360)
}

/// Canonical default display name for each built-in `NAVIGATOR_AVATARS` slug.
pub fn default_navigator_name(avatar_id: &str) -> &'static str {
    match avatar_id {
        "navigator_agent_01_glacier_blue" => "Atlas",
        "navigator_agent_02_golden_amber" => "Aurelia",
        "navigator_agent_03_lime_mint" => "Mint",
        "navigator_agent_04_cyberpunk_violet" => "Iris",
        "navigator_agent_05_sakura_pink" => "Sakura",
        "navigator_agent_06_coral_sunset" => "Sol",
        "navigator_agent_07_volcanic_ruby" => "Ember",
        "navigator_agent_08_ocean_teal" => "Reef",
        "navigator_agent_09_cyber_charcoal" => "Onyx",
        "navigator_agent_10_steampunk_bronze" => "Brass",
        "navigator_agent_11_lavender_sky" => "Luna",
        "navigator_agent_12_forest_moss" => "Fern",
        "navigator_agent_13_snow_white" => "Polar",
        "navigator_agent_14_cosmic_navy" => "Vega",
        "navigator_agent_15_autumn_amber" => "Maple",
        "navigator_agent_16_matrix_green" => "Neo",
        _ => "Navigator",
    }
}

pub fn valid_navigator_avatar(id: &str) -> Option<&'static str> {
    NAVIGATOR_AVATARS
        .iter()
        .find(|(slug, _)| *slug == id)
        .map(|(slug, _)| *slug)
}

/// Resolves a Navigator chat's avatar: explicit per-chat choice -> profile default ->
/// deterministic random selection seeded from `chat_id` (UUIDv4).
pub fn pick_navigator_avatar(
    chat_id: &str,
    configured: Option<&str>,
    default_setting: Option<&str>,
) -> String {
    if let Some(id) = configured.and_then(valid_navigator_avatar) {
        return id.to_string();
    }
    if let Some(id) = default_setting.and_then(valid_navigator_avatar) {
        return id.to_string();
    }
    // FNV-1a 64-bit hash over the random UUIDv4 chat_id for uniform random distribution.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in chat_id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let idx = (h as usize) % NAVIGATOR_AVATARS.len();
    NAVIGATOR_AVATARS[idx].0.to_string()
}

/// A missing override falls through to the next setting. Explicit Inherit follows
/// the Navigator chat's live access mode, independent of its read-only sandbox.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkerAccessPolicy {
    #[default]
    Inherit,
    Supervised,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

impl WorkerAccessPolicy {
    pub fn resolve(self, navigator_access: AccessMode) -> AccessMode {
        match self {
            Self::Inherit => navigator_access,
            Self::Supervised => AccessMode::Supervised,
            Self::AutoAcceptEdits => AccessMode::AutoAcceptEdits,
            Self::Auto => AccessMode::Auto,
            Self::FullAccess => AccessMode::FullAccess,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Inherit => "Match Navigator",
            Self::Supervised => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Supervised => "supervised",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
        }
    }
}

impl From<AccessMode> for WorkerAccessPolicy {
    fn from(mode: AccessMode) -> Self {
        match mode {
            AccessMode::Supervised => Self::Supervised,
            AccessMode::AutoAcceptEdits => Self::AutoAcceptEdits,
            AccessMode::Auto => Self::Auto,
            AccessMode::FullAccess => Self::FullAccess,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NavigatorWritePolicy {
    /// Read-only while tasks/workers are active or unlanded; unlocks direct write access on the
    /// target checkout (bounded by the chat's Access pill) once all tasks are landed/quiescent
    /// with zero active workers.
    #[default]
    WhenQuiescent,
    /// Always strictly read-only — all edits must be delegated to worker chats.
    ReadOnly,
}

impl NavigatorWritePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WhenQuiescent => "whenQuiescent",
            Self::ReadOnly => "readOnly",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WhenQuiescent => "Writable when quiescent",
            Self::ReadOnly => "Always read-only",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigatorConfig {
    /// Optional custom Navigator name (`None` falls back to the avatar's canonical default name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional custom accent hue in degrees (`0..=359`; `None` uses the portrait's original palette).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_hue: Option<u16>,
    /// Selected Fleet Preset ID (`None` uses the profile default / Auto Fleet).
    #[serde(default, alias = "fleetPresetId", skip_serializing_if = "Option::is_none")]
    pub crew_preset_id: Option<String>,
    /// Selected avatar slug from `NAVIGATOR_AVATARS` (randomly assigned on creation when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// Independent access ceiling granted to worker chats (decoupled from Navigator's read-only constraint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_access: Option<WorkerAccessPolicy>,
    /// Require an independent Reviewer worker before landing code tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_reviewer: Option<bool>,
    /// Per-chat override for max concurrent running workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_workers: Option<u32>,
    /// Per-chat override for max retry/fix waves per task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries_per_task: Option<u32>,
    /// Per-chat override for max delegation depth (clamped to 1..=3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u8>,
    /// Optional per-chat soft USD budget cap across Navigator + descendant workers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_budget_usd: Option<f64>,
    /// Per-chat override for Navigator write-access policy (`None` follows settings default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_policy: Option<NavigatorWritePolicy>,
    /// Legacy wire flag kept for backwards compatibility (`write_policy` is authoritative).
    #[serde(default = "default_true")]
    pub read_only_navigator: bool,
}

fn default_true() -> bool {
    true
}

impl Default for NavigatorConfig {
    fn default() -> Self {
        Self {
            name: None,
            accent_hue: None,
            crew_preset_id: None,
            avatar: None,
            worker_access: None,
            require_reviewer: None,
            max_concurrent_workers: None,
            max_retries_per_task: None,
            max_depth: None,
            soft_budget_usd: None,
            write_policy: None,
            read_only_navigator: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MissionStatus {
    #[default]
    Active,
    PausedGuardrail,
    AwaitingUser,
    Completed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MissionPauseReason {
    #[serde(rename_all = "camelCase")]
    ConcurrencyCap { limit: u32 },
    #[serde(rename_all = "camelCase")]
    RetryLimit { task_id: String, attempts: u32 },
    #[serde(rename_all = "camelCase")]
    DepthLimit { max_depth: u8 },
    #[serde(rename_all = "camelCase")]
    SoftBudget { spent_usd: f64, cap_usd: f64 },
    #[serde(rename_all = "camelCase")]
    RateLimitExhausted { harness: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MissionRole {
    #[default]
    Implementer,
    Reviewer,
    Scout,
    Tester,
    Integrator,
    Custom,
}

impl MissionRole {
    pub fn as_str(self) -> &'static str {
        match self {
            MissionRole::Implementer => "implementer",
            MissionRole::Reviewer => "reviewer",
            MissionRole::Scout => "scout",
            MissionRole::Tester => "tester",
            MissionRole::Integrator => "integrator",
            MissionRole::Custom => "custom",
        }
    }

    pub fn parse_with_name(s: &str) -> (Self, Option<String>) {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return (MissionRole::Implementer, None);
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "implementer" => (MissionRole::Implementer, None),
            "reviewer" => (MissionRole::Reviewer, None),
            "scout" => (MissionRole::Scout, None),
            "tester" => (MissionRole::Tester, None),
            "integrator" => (MissionRole::Integrator, None),
            "custom" => (MissionRole::Custom, None),
            _ => (MissionRole::Custom, Some(trimmed.to_string())),
        }
    }

    pub fn is_builtin_slug(s: &str) -> bool {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "implementer" | "reviewer" | "scout" | "tester" | "integrator" | "custom"
        )
    }

    pub fn is_read_only(self) -> bool {
        matches!(self, MissionRole::Reviewer | MissionRole::Scout)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskIsolation {
    #[default]
    Auto,
    Shared,
    Worktree,
    Cloud,
    Remote,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MissionTaskStatus {
    #[default]
    Planned,
    Running,
    AwaitingInput,
    Reviewing,
    FixRequested,
    Landing,
    Landed,
    Failed,
    Cancelled,
}

impl MissionTaskStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            MissionTaskStatus::Landed | MissionTaskStatus::Failed | MissionTaskStatus::Cancelled
        )
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            MissionTaskStatus::Running
                | MissionTaskStatus::AwaitingInput
                | MissionTaskStatus::Reviewing
                | MissionTaskStatus::Landing
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewVerdict {
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRecord {
    pub reviewer_chat_id: String,
    pub harness: HarnessId,
    pub commit_sha: String,
    pub verdict: ReviewVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub reviewed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MissionTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub role: MissionRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub status: MissionTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub isolation: TaskIsolation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_commit: Option<String>,
    #[serde(default)]
    pub worktree_hibernated: bool,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub max_attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_removed: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewRecord>,
    pub updated_at: DateTime<Utc>,
}

impl MissionTask {
    pub fn effective_role_name(&self) -> &str {
        self.role_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.role.as_str())
    }
}

impl Default for MissionTask {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            role: MissionRole::Implementer,
            role_name: None,
            depends_on: Vec::new(),
            status: MissionTaskStatus::Planned,
            worker_chat_id: None,
            reviewer_chat_id: None,
            target_device_id: None,
            harness: None,
            model: None,
            isolation: TaskIsolation::Auto,
            worktree_id: None,
            worktree_path: None,
            branch: None,
            base_commit: None,
            head_commit: None,
            landed_commit: None,
            worktree_hibernated: false,
            attempts: 0,
            max_attempts: 0,
            diff_added: None,
            diff_removed: None,
            summary: None,
            last_error: None,
            review: None,
            updated_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MissionBoard {
    pub mission_id: String,
    #[serde(default = "default_wave")]
    pub wave: u32,
    pub goal: String,
    #[serde(default)]
    pub status: MissionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<MissionPauseReason>,
    #[serde(default)]
    pub tasks: Vec<MissionTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_summary: Option<String>,
    pub updated_at: DateTime<Utc>,
}

fn default_wave() -> u32 {
    1
}

impl Default for MissionBoard {
    fn default() -> Self {
        Self {
            mission_id: String::new(),
            wave: 1,
            goal: String::new(),
            status: MissionStatus::Active,
            pause_reason: None,
            tasks: Vec::new(),
            completion_summary: None,
            updated_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissionSummary {
    pub wave: u32,
    pub status: MissionStatus,
    pub total: usize,
    pub active: usize,
    pub landed: usize,
    pub awaiting_input: usize,
    pub failed: usize,
}

impl MissionBoard {
    pub fn summary(&self) -> MissionSummary {
        let mut s = MissionSummary {
            wave: self.wave,
            status: self.status,
            total: self.tasks.len(),
            ..Default::default()
        };
        for task in &self.tasks {
            if task.status.is_active() {
                s.active += 1;
            }
            match task.status {
                MissionTaskStatus::Landed => s.landed += 1,
                MissionTaskStatus::AwaitingInput => s.awaiting_input += 1,
                MissionTaskStatus::Failed => s.failed += 1,
                _ => {}
            }
        }
        s
    }

    pub fn task(&self, id: &str) -> Option<&MissionTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    pub fn task_mut(&mut self, id: &str) -> Option<&mut MissionTask> {
        self.tasks.iter_mut().find(|t| t.id == id)
    }

    /// Compact digest injected into Navigator wakes and system instructions so context
    /// stays small and survives engine restarts or mid-thread harness switches.
    pub fn compact_digest(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "<mission-board id=\"{}\" wave=\"{}\" status=\"{:?}\">\nGoal: {}\n",
            self.mission_id, self.wave, self.status, self.goal
        ));
        if let Some(reason) = &self.pause_reason {
            out.push_str(&format!("Paused: {:?}\n", reason));
        }
        for task in &self.tasks {
            let harness = task
                .harness
                .as_ref()
                .map(|h| h.as_str())
                .unwrap_or("unassigned");
            let branch = task.branch.as_deref().unwrap_or("-");
            let chat = task.worker_chat_id.as_deref().unwrap_or("-");
            let review = task
                .review
                .as_ref()
                .map(|r| {
                    format!(
                        "{:?}@{}",
                        r.verdict,
                        r.commit_sha.chars().take(7).collect::<String>()
                    )
                })
                .unwrap_or_else(|| "-".to_string());
            let role_label = task.effective_role_name();
            let attempts = if task.max_attempts > 0 {
                format!("{}/{}", task.attempts, task.max_attempts)
            } else {
                format!("{}", task.attempts)
            };
            out.push_str(&format!(
                "- [{}] {} ({}, {:?}, harness={}, chat={}, branch={}, attempts={}, review={})",
                task.id,
                task.title,
                role_label,
                task.status,
                harness,
                chat,
                branch,
                attempts,
                review
            ));
            if let Some(err) = &task.last_error {
                out.push_str(&format!(
                    " err={}",
                    err.chars().take(120).collect::<String>()
                ));
            }
            out.push('\n');
        }
        out.push_str("</mission-board>");
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ExecutionTarget {
    #[default]
    SameHost,
    Cloud,
    #[serde(rename_all = "camelCase")]
    Device {
        device_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTarget {
    pub harness: HarnessId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningLevel>,
    #[serde(default)]
    pub target: ExecutionTarget,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CrewPresetScope {
    Builtin,
    #[default]
    ProfileLocal,
    OrgShared,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewRoleSpec {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_threads: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_access: Option<WorkerAccessPolicy>,
    pub role: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub preferred: Vec<AgentTarget>,
    #[serde(default)]
    pub default_isolation: TaskIsolation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewPreset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_workers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_access: Option<WorkerAccessPolicy>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub scope: CrewPresetScope,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_navigator: Option<AgentTarget>,
    #[serde(default)]
    pub roles: Vec<CrewRoleSpec>,
    #[serde(default)]
    pub require_reviewer: bool,
    #[serde(default = "default_true")]
    pub cross_harness_review: bool,
    #[serde(default)]
    pub allow_harnesses: Vec<HarnessId>,
    #[serde(default)]
    pub deny_harnesses: Vec<HarnessId>,
    #[serde(default)]
    pub default_target: ExecutionTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnomalyKind {
    Stall,
    ErrorLoop,
    RateLimit,
    ContextPressure,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NavigatorSettings {
    #[serde(default = "default_crew_preset_id", alias = "defaultFleetPresetId")]
    pub default_crew_preset_id: String,
    /// Optional default avatar slug (`None` = random selection for each new Navigator).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_avatar: Option<String>,
    #[serde(default = "default_worker_access")]
    pub default_worker_access: WorkerAccessPolicy,
    #[serde(default)]
    pub default_require_reviewer: bool,
    #[serde(default = "default_max_concurrent")]
    pub max_concurrent_workers: u32,
    #[serde(default = "default_max_retries")]
    pub max_retries_per_task: u32,
    #[serde(default = "default_max_depth")]
    pub max_depth: u8,
    #[serde(default = "default_stall_timeout_secs")]
    pub stall_timeout_secs: u64,
    #[serde(default = "default_error_loop_threshold")]
    pub error_loop_threshold: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_budget_usd: Option<f64>,
    #[serde(default)]
    pub land_mode: LandMode,
    #[serde(default)]
    pub default_write_policy: NavigatorWritePolicy,
    #[serde(default)]
    pub presets: Vec<CrewPreset>,
}

fn default_crew_preset_id() -> String {
    "auto-crew".to_string()
}

fn default_worker_access() -> WorkerAccessPolicy {
    WorkerAccessPolicy::Inherit
}

fn default_max_concurrent() -> u32 {
    4
}

fn default_max_retries() -> u32 {
    3
}

fn default_max_depth() -> u8 {
    1
}

fn default_stall_timeout_secs() -> u64 {
    300
}

fn default_error_loop_threshold() -> u32 {
    4
}

impl Default for NavigatorSettings {
    fn default() -> Self {
        Self {
            default_crew_preset_id: default_crew_preset_id(),
            default_avatar: None,
            default_worker_access: default_worker_access(),
            default_require_reviewer: false,
            max_concurrent_workers: default_max_concurrent(),
            max_retries_per_task: default_max_retries(),
            max_depth: default_max_depth(),
            stall_timeout_secs: default_stall_timeout_secs(),
            error_loop_threshold: default_error_loop_threshold(),
            soft_budget_usd: None,
            land_mode: LandMode::Merge,
            default_write_policy: NavigatorWritePolicy::WhenQuiescent,
            presets: Vec::new(),
        }
    }
}

impl NavigatorSettings {
    pub fn sanitized(mut self) -> Self {
        self.presets = self
            .presets
            .into_iter()
            .map(CrewPreset::sanitized)
            .collect();
        self.max_concurrent_workers = self.max_concurrent_workers.clamp(1, 12);
        self.max_retries_per_task = self.max_retries_per_task.clamp(1, 10);
        self.max_depth = self.max_depth.clamp(1, 3);
        self.stall_timeout_secs = self.stall_timeout_secs.clamp(60, 3600);
        self.error_loop_threshold = self.error_loop_threshold.clamp(2, 12);
        if let Some(budget) = self.soft_budget_usd
            && (!budget.is_finite() || budget <= 0.0)
        {
            self.soft_budget_usd = None;
        }
        self.default_avatar = self
            .default_avatar
            .as_deref()
            .and_then(valid_navigator_avatar)
            .map(str::to_owned);
        self.default_crew_preset_id = self.default_crew_preset_id.trim().to_owned();
        if self.default_crew_preset_id.is_empty()
            || !self
                .all_presets()
                .iter()
                .any(|p| p.id == self.default_crew_preset_id)
        {
            self.default_crew_preset_id = default_crew_preset_id();
        }
        self
    }

    pub fn all_presets(&self) -> Vec<CrewPreset> {
        let mut out = builtin_crew_presets();
        for preset in &self.presets {
            if let Some(existing) = out.iter_mut().find(|p| p.id == preset.id) {
                *existing = preset.clone();
            } else {
                out.push(preset.clone());
            }
        }
        out
    }

    pub fn resolve_preset(&self, id: Option<&str>) -> CrewPreset {
        let target_id = id.unwrap_or(&self.default_crew_preset_id);
        let all = self.all_presets();
        all.iter()
            .find(|p| p.id == target_id)
            .cloned()
            .unwrap_or_else(|| builtin_crew_presets().into_iter().next().unwrap())
    }
}

pub fn is_builtin_preset_id(id: &str) -> bool {
    matches!(id, "auto-crew" | "cross-review" | "cloud-parallel")
}

/// Candidate harness availability for crew routing and cross-harness review checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrewHarnessEligibility {
    pub harness: HarnessId,
    pub installed: bool,
    pub enabled: bool,
    pub connected: bool,
}

impl CrewPreset {
    pub fn allows_harness(&self, harness: HarnessId) -> bool {
        !self.deny_harnesses.contains(&harness)
            && (self.allow_harnesses.is_empty() || self.allow_harnesses.contains(&harness))
    }

    pub fn role_spec(&self, role: &str) -> Option<&CrewRoleSpec> {
        self.roles
            .iter()
            .find(|r| r.role.eq_ignore_ascii_case(role))
    }

    /// Returns true if `role` is a built-in role slug or explicitly declared in this preset.
    pub fn is_known_role(&self, role: &str) -> bool {
        let trimmed = role.trim();
        !trimmed.is_empty()
            && (MissionRole::is_builtin_slug(trimmed) || self.role_spec(trimmed).is_some())
    }

    /// Single shared eligibility predicate for crew routing and cross-harness review:
    /// excludes `Mock`, uninstalled, disabled, disconnected, and preset-disallowed harnesses.
    pub fn is_eligible_crew_harness(&self, candidate: CrewHarnessEligibility) -> bool {
        candidate.harness != HarnessId::Mock
            && candidate.installed
            && candidate.enabled
            && candidate.connected
            && self.allows_harness(candidate.harness)
    }

    /// Returns true when cross-harness review should be enforced for a task implemented by
    /// `implementer_harness`, given the currently available harnesses.
    pub fn should_enforce_cross_harness_review(
        &self,
        implementer_harness: Option<HarnessId>,
        candidates: &[CrewHarnessEligibility],
    ) -> bool {
        if !self.cross_harness_review {
            return false;
        }
        let Some(impl_harness) = implementer_harness else {
            return false;
        };
        candidates
            .iter()
            .copied()
            .any(|c| self.is_eligible_crew_harness(c) && c.harness != impl_harness)
    }

    pub fn sanitized(mut self) -> Self {
        if is_builtin_preset_id(&self.id) {
            self.scope = CrewPresetScope::Builtin;
        }
        self.max_concurrent_workers = self.max_concurrent_workers.map(|n| n.clamp(1, 12));
        self.max_depth = self.max_depth.map(|n| n.clamp(1, 3));
        for pool in [&mut self.allow_harnesses, &mut self.deny_harnesses] {
            let mut seen = std::collections::HashSet::new();
            pool.retain(|h| seen.insert(*h));
        }
        self.roles.retain_mut(|r| {
            r.role = r.role.trim().to_owned();
            r.max_threads = r.max_threads.map(|n| n.clamp(1, 12));
            !r.role.is_empty()
        });
        for target in self
            .default_navigator
            .iter_mut()
            .chain(self.roles.iter_mut().flat_map(|r| &mut r.preferred))
        {
            target.model = target
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_owned);
        }
        self
    }
}

pub fn builtin_crew_presets() -> Vec<CrewPreset> {
    vec![
        CrewPreset {
            max_concurrent_workers: None,
            max_depth: None,
            worker_access: None,
            id: "auto-crew".to_string(),
            name: "Auto Fleet".to_string(),
            scope: CrewPresetScope::Builtin,
            description: "Dynamically picks from connected harnesses with healthy rate-limit headroom; adaptive worktree isolation.".to_string(),
            default_navigator: None,
            roles: vec![
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "implementer".to_string(),
                    description: "Writes code and tests in isolated worktrees when parallelized.".to_string(),
                    preferred: Vec::new(),
                    default_isolation: TaskIsolation::Auto,
                },
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "scout".to_string(),
                    description: "Read-only exploration and research on the shared checkout.".to_string(),
                    preferred: Vec::new(),
                    default_isolation: TaskIsolation::Shared,
                },
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "reviewer".to_string(),
                    description: "Read-only diff auditor verifying correctness and tests.".to_string(),
                    preferred: Vec::new(),
                    default_isolation: TaskIsolation::Shared,
                },
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "integrator".to_string(),
                    description: "Short-lived specialist resolving git merge conflicts.".to_string(),
                    preferred: Vec::new(),
                    default_isolation: TaskIsolation::Shared,
                },
            ],
            require_reviewer: false,
            cross_harness_review: true,
            allow_harnesses: Vec::new(),
            deny_harnesses: Vec::new(),
            default_target: ExecutionTarget::SameHost,
        },
        CrewPreset {
            max_concurrent_workers: None,
            max_depth: None,
            worker_access: None,
            id: "cross-review".to_string(),
            name: "Cross-Review Fleet".to_string(),
            scope: CrewPresetScope::Builtin,
            description: "Requires an independent read-only Reviewer on a different harness than the Implementer before landing.".to_string(),
            default_navigator: None,
            roles: vec![
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "implementer".to_string(),
                    description: "Primary implementation worker (prefers Codex, then Claude Code).".to_string(),
                    preferred: vec![
                        AgentTarget {
                            harness: HarnessId::Codex,
                            model: None,
                            reasoning: None,
                            target: ExecutionTarget::SameHost,
                        },
                        AgentTarget {
                            harness: HarnessId::ClaudeCode,
                            model: None,
                            reasoning: None,
                            target: ExecutionTarget::SameHost,
                        },
                    ],
                    default_isolation: TaskIsolation::Auto,
                },
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "reviewer".to_string(),
                    description: "Independent read-only reviewer (prefers Claude Code, then Antigravity/Codex).".to_string(),
                    preferred: vec![
                        AgentTarget {
                            harness: HarnessId::ClaudeCode,
                            model: None,
                            reasoning: None,
                            target: ExecutionTarget::SameHost,
                        },
                        AgentTarget {
                            harness: HarnessId::Antigravity,
                            model: None,
                            reasoning: None,
                            target: ExecutionTarget::SameHost,
                        },
                        AgentTarget {
                            harness: HarnessId::Codex,
                            model: None,
                            reasoning: None,
                            target: ExecutionTarget::SameHost,
                        },
                    ],
                    default_isolation: TaskIsolation::Shared,
                },
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "scout".to_string(),
                    description: "Fast read-only codebase scout.".to_string(),
                    preferred: vec![
                        AgentTarget {
                            harness: HarnessId::Antigravity,
                            model: None,
                            reasoning: None,
                            target: ExecutionTarget::SameHost,
                        },
                        AgentTarget {
                            harness: HarnessId::ClaudeCode,
                            model: None,
                            reasoning: None,
                            target: ExecutionTarget::SameHost,
                        },
                    ],
                    default_isolation: TaskIsolation::Shared,
                },
            ],
            require_reviewer: true,
            cross_harness_review: true,
            allow_harnesses: Vec::new(),
            deny_harnesses: Vec::new(),
            default_target: ExecutionTarget::SameHost,
        },
        CrewPreset {
            max_concurrent_workers: None,
            max_depth: None,
            worker_access: None,
            id: "cloud-parallel".to_string(),
            name: "Cloud Parallel Fleet".to_string(),
            scope: CrewPresetScope::Builtin,
            description: "Dispatches heavy parallel implementation and testing onto Cloud sandboxes with verified patch-bundle landing.".to_string(),
            default_navigator: None,
            roles: vec![
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "implementer".to_string(),
                    description: "Parallel worker running on an isolated Cloud sandbox.".to_string(),
                    preferred: Vec::new(),
                    default_isolation: TaskIsolation::Cloud,
                },
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "tester".to_string(),
                    description: "Verification worker running suites on Cloud.".to_string(),
                    preferred: Vec::new(),
                    default_isolation: TaskIsolation::Cloud,
                },
                CrewRoleSpec {
                    enabled: true,
                    max_threads: None,
                    worker_access: None,
                    role: "reviewer".to_string(),
                    description: "Local read-only reviewer checking incoming patches.".to_string(),
                    preferred: Vec::new(),
                    default_isolation: TaskIsolation::Shared,
                },
            ],
            require_reviewer: false,
            cross_harness_review: true,
            allow_harnesses: Vec::new(),
            deny_harnesses: Vec::new(),
            default_target: ExecutionTarget::Cloud,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_kind_lenient_defaults_to_standard() {
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default, deserialize_with = "lenient_chat_kind")]
            kind: ChatKind,
        }
        let w: Wrap = serde_json::from_str("{}").unwrap();
        assert_eq!(w.kind, ChatKind::Standard);
        let w: Wrap = serde_json::from_str(r#"{"kind":"navigator"}"#).unwrap();
        assert_eq!(w.kind, ChatKind::Navigator);
        let w: Wrap = serde_json::from_str(r#"{"kind":"future-role"}"#).unwrap();
        assert_eq!(w.kind, ChatKind::Standard);
    }

    #[test]
    fn reviewer_override_preserves_legacy_booleans_and_omission() {
        let cfg: NavigatorConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.require_reviewer, None);
        assert!(
            serde_json::to_value(cfg)
                .unwrap()
                .get("requireReviewer")
                .is_none()
        );
        for flag in [false, true] {
            let cfg: NavigatorConfig =
                serde_json::from_value(serde_json::json!({"requireReviewer":flag})).unwrap();
            assert_eq!(cfg.require_reviewer, Some(flag));
            assert_eq!(serde_json::to_value(cfg).unwrap()["requireReviewer"], flag);
        }
    }

    #[test]
    fn worker_access_policy_wire_and_resolution() {
        use WorkerAccessPolicy as Policy;
        assert_eq!(
            NavigatorSettings::default().default_worker_access,
            Policy::Inherit
        );
        let chat: NavigatorConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(chat.worker_access, None);
        assert!(
            serde_json::to_value(chat)
                .unwrap()
                .get("workerAccess")
                .is_none()
        );
        for mode in AccessMode::WITH_AUTO {
            let policy = Policy::from(mode);
            let legacy = serde_json::to_value(mode).unwrap();
            assert_eq!(legacy, policy.as_str());
            assert_eq!(serde_json::to_value(policy).unwrap(), legacy);
            let cfg: NavigatorConfig =
                serde_json::from_value(serde_json::json!({"workerAccess":legacy})).unwrap();
            assert_eq!(cfg.worker_access, Some(policy));
            for live in AccessMode::WITH_AUTO {
                assert_eq!(policy.resolve(live), mode);
                assert_eq!(Policy::Inherit.resolve(live), live);
            }
        }
        let role: CrewRoleSpec =
            serde_json::from_str(r#"{"role":"tester","workerAccess":"inherit"}"#).unwrap();
        assert_eq!(role.worker_access, Some(Policy::Inherit));
        assert_eq!(
            serde_json::to_value(role).unwrap()["workerAccess"],
            "inherit"
        );
    }

    #[test]
    fn crew_defaults_and_overrides_roundtrip() {
        let old: CrewPreset =
            serde_json::from_str(r#"{"id":"old","name":"Old","roles":[{"role":"Scout"}]}"#)
                .unwrap();
        let scout = old.role_spec("scout").unwrap();
        assert!(scout.enabled && scout.max_threads.is_none());
        assert_eq!(
            (old.max_concurrent_workers, old.max_depth, old.worker_access),
            (None, None, None)
        );
        assert!(old.allows_harness(HarnessId::Mock));
        let settings: NavigatorSettings = serde_json::from_value(serde_json::json!({
            "presets":[{"id":"auto-crew","name":"Test","maxConcurrentWorkers":0,
            "maxDepth":4,"workerAccess":"full-access","allowHarnesses":["codex","mock","codex"],
            "denyHarnesses":["mock","mock"],"roles":[{"role":" "},{"role":" Scout ",
            "enabled":false,"maxThreads":19,"preferred":[{"harness":"codex","model":" "}]}]}]
        }))
        .unwrap();
        let p = settings.sanitized().presets.remove(0);
        assert_eq!(p.scope, CrewPresetScope::Builtin);
        assert_eq!(
            (p.max_concurrent_workers, p.max_depth, p.worker_access),
            (Some(1), Some(3), Some(WorkerAccessPolicy::FullAccess))
        );
        assert_eq!(
            (
                p.allow_harnesses.len(),
                p.deny_harnesses.len(),
                p.roles.len()
            ),
            (2, 1, 1)
        );
        assert!(p.allows_harness(HarnessId::Codex));
        assert!(!p.allows_harness(HarnessId::Mock));
        assert!(!p.allows_harness(HarnessId::Cursor));
        let r = p.role_spec("SCOUT").unwrap();
        assert!(!r.enabled);
        assert_eq!(r.max_threads, Some(12));
        assert_eq!(r.preferred[0].model, None);
        assert_eq!(
            serde_json::from_value::<CrewPreset>(serde_json::to_value(&p).unwrap()).unwrap(),
            p
        );
    }

    #[test]
    fn navigator_settings_sanitizes_bounds() {
        let s = NavigatorSettings {
            max_concurrent_workers: 99,
            max_retries_per_task: 0,
            max_depth: 9,
            stall_timeout_secs: 5,
            error_loop_threshold: 1,
            soft_budget_usd: Some(-5.0),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.max_concurrent_workers, 12);
        assert_eq!(s.max_retries_per_task, 1);
        assert_eq!(s.max_depth, 3);
        assert_eq!(s.stall_timeout_secs, 60);
        assert_eq!(s.error_loop_threshold, 2);
        assert_eq!(s.soft_budget_usd, None);
    }

    #[test]
    fn mission_board_summary_and_digest() {
        let board = MissionBoard {
            mission_id: "m-1".into(),
            wave: 2,
            goal: "Harden WS reconnect".into(),
            status: MissionStatus::Active,
            tasks: vec![
                MissionTask {
                    id: "t1".into(),
                    title: "Auth refresh".into(),
                    status: MissionTaskStatus::Landed,
                    harness: Some(HarnessId::Codex),
                    ..Default::default()
                },
                MissionTask {
                    id: "t2".into(),
                    title: "Backoff tests".into(),
                    status: MissionTaskStatus::AwaitingInput,
                    harness: Some(HarnessId::ClaudeCode),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let summary = board.summary();
        assert_eq!(summary.total, 2);
        assert_eq!(summary.landed, 1);
        assert_eq!(summary.active, 1);
        assert_eq!(summary.awaiting_input, 1);
        let digest = board.compact_digest();
        assert!(digest.contains("<mission-board"));
        assert!(digest.contains("Harden WS reconnect"));
        assert!(digest.contains("Auth refresh"));
    }

    #[test]
    fn navigator_avatar_picks_random_by_default_and_honors_choice() {
        let a = pick_navigator_avatar("chat-uuid-1", None, None);
        let b = pick_navigator_avatar("chat-uuid-2", None, None);
        assert!(valid_navigator_avatar(&a).is_some());
        assert!(valid_navigator_avatar(&b).is_some());
        assert_eq!(a, pick_navigator_avatar("chat-uuid-1", None, None));
        assert_eq!(
            pick_navigator_avatar(
                "chat-uuid-1",
                Some("navigator_agent_04_cyberpunk_violet"),
                Some("navigator_agent_01_glacier_blue")
            ),
            "navigator_agent_04_cyberpunk_violet"
        );
        assert_eq!(
            pick_navigator_avatar("chat-uuid-1", None, Some("navigator_agent_16_matrix_green")),
            "navigator_agent_16_matrix_green"
        );
        // Invalid slug safely falls back to random valid avatar
        assert!(
            valid_navigator_avatar(&pick_navigator_avatar("chat-uuid-3", Some("bogus"), None))
                .is_some()
        );
    }

    #[test]
    fn custom_role_parse_effective_name_and_digest() {
        assert_eq!(
            MissionRole::parse_with_name("implementer"),
            (MissionRole::Implementer, None)
        );
        assert_eq!(
            MissionRole::parse_with_name(" Reviewer "),
            (MissionRole::Reviewer, None)
        );
        assert_eq!(
            MissionRole::parse_with_name("scout"),
            (MissionRole::Scout, None)
        );
        assert_eq!(
            MissionRole::parse_with_name("tester"),
            (MissionRole::Tester, None)
        );
        assert_eq!(
            MissionRole::parse_with_name("integrator"),
            (MissionRole::Integrator, None)
        );
        assert_eq!(
            MissionRole::parse_with_name("custom"),
            (MissionRole::Custom, None)
        );
        assert_eq!(
            MissionRole::parse_with_name("  ui-and-visual-specialist  "),
            (
                MissionRole::Custom,
                Some("ui-and-visual-specialist".to_string())
            )
        );

        let (role, role_name) = MissionRole::parse_with_name("ui-and-visual-specialist");
        let task = MissionTask {
            id: "ui-1".into(),
            title: "Polish sidebar".into(),
            role,
            role_name,
            attempts: 1,
            ..Default::default()
        };
        assert_eq!(task.max_attempts, 0);
        assert_eq!(task.effective_role_name(), "ui-and-visual-specialist");
        let wire = serde_json::to_value(&task).unwrap();
        assert_eq!(wire["roleName"], "ui-and-visual-specialist");
        assert_eq!(wire["role"], "custom");
        let roundtrip: MissionTask = serde_json::from_value(wire).unwrap();
        assert_eq!(roundtrip.effective_role_name(), "ui-and-visual-specialist");

        let explicit_limit = MissionTask {
            id: "t2".into(),
            title: "Tests".into(),
            role: MissionRole::Tester,
            attempts: 2,
            max_attempts: 4,
            ..Default::default()
        };
        let board = MissionBoard {
            mission_id: "m-custom".into(),
            goal: "Ship UI".into(),
            tasks: vec![task, explicit_limit],
            ..Default::default()
        };
        let digest = board.compact_digest();
        assert!(digest.contains("ui-and-visual-specialist"));
        assert!(digest.contains("attempts=1,"));
        assert!(!digest.contains("attempts=1/0"));
        assert!(digest.contains("attempts=2/4,"));
    }

    #[test]
    fn navigator_settings_sanitizes_default_crew_preset_id() {
        let invalid = NavigatorSettings {
            default_crew_preset_id: "does-not-exist".into(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(invalid.default_crew_preset_id, "auto-crew");

        let builtin = NavigatorSettings {
            default_crew_preset_id: " cross-review ".into(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(builtin.default_crew_preset_id, "cross-review");

        let custom = serde_json::from_value::<NavigatorSettings>(serde_json::json!({
            "defaultCrewPresetId": "design-crew",
            "presets": [{"id": "design-crew", "name": "Design Crew"}]
        }))
        .unwrap()
        .sanitized();
        assert_eq!(custom.default_crew_preset_id, "design-crew");
    }

    #[test]
    fn crew_preset_known_role_validation_rejects_typos() {
        let mut preset = NavigatorSettings::default().resolve_preset(None);
        preset.roles.push(CrewRoleSpec {
            enabled: true,
            max_threads: Some(2),
            worker_access: None,
            role: "ui-specialist".into(),
            description: "UI specialist".into(),
            preferred: Vec::new(),
            default_isolation: TaskIsolation::Worktree,
        });
        for builtin in [
            "implementer",
            "reviewer",
            "scout",
            "tester",
            "integrator",
            "custom",
            "Reviewer",
        ] {
            assert!(preset.is_known_role(builtin), "{builtin} should be known");
        }
        assert!(preset.is_known_role("ui-specialist"));
        assert!(preset.is_known_role("UI-Specialist"));
        assert!(!preset.is_known_role("reveiwer"));
        assert!(!preset.is_known_role("unknown-role"));
        assert!(!preset.is_known_role("   "));
    }

    #[test]
    fn cross_harness_eligibility_excludes_mock_disabled_uninstalled_and_disconnected() {
        let mut preset = NavigatorSettings::default().resolve_preset(Some("cross-review"));
        assert!(preset.cross_harness_review);

        let single_provider_with_noise = [
            CrewHarnessEligibility {
                harness: HarnessId::Codex,
                installed: true,
                enabled: true,
                connected: true,
            },
            CrewHarnessEligibility {
                harness: HarnessId::Mock,
                installed: true,
                enabled: true,
                connected: true,
            },
            CrewHarnessEligibility {
                harness: HarnessId::ClaudeCode,
                installed: true,
                enabled: false,
                connected: true,
            },
            CrewHarnessEligibility {
                harness: HarnessId::Cursor,
                installed: true,
                enabled: true,
                connected: false,
            },
            CrewHarnessEligibility {
                harness: HarnessId::Grok,
                installed: false,
                enabled: true,
                connected: true,
            },
        ];
        assert!(
            !preset.should_enforce_cross_harness_review(
                Some(HarnessId::Codex),
                &single_provider_with_noise
            )
        );

        let two_real_providers = [
            CrewHarnessEligibility {
                harness: HarnessId::Codex,
                installed: true,
                enabled: true,
                connected: true,
            },
            CrewHarnessEligibility {
                harness: HarnessId::ClaudeCode,
                installed: true,
                enabled: true,
                connected: true,
            },
        ];
        assert!(
            preset.should_enforce_cross_harness_review(Some(HarnessId::Codex), &two_real_providers)
        );

        // Denying the other provider disables cross-harness enforcement (no deadlock).
        preset.deny_harnesses.push(HarnessId::ClaudeCode);
        assert!(
            !preset
                .should_enforce_cross_harness_review(Some(HarnessId::Codex), &two_real_providers)
        );

        // Disabling cross_harness_review disables enforcement even with two providers.
        preset.deny_harnesses.clear();
        preset.cross_harness_review = false;
        assert!(
            !preset
                .should_enforce_cross_harness_review(Some(HarnessId::Codex), &two_real_providers)
        );
    }

    #[test]
    fn builtin_fleet_presets_preserve_ids_and_serde_wire_keys() {
        let presets = builtin_crew_presets();
        let pairs: Vec<(&str, &str)> = presets
            .iter()
            .map(|p| (p.id.as_str(), p.name.as_str()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("auto-crew", "Auto Fleet"),
                ("cross-review", "Cross-Review Fleet"),
                ("cloud-parallel", "Cloud Parallel Fleet"),
            ]
        );

        let from_legacy: NavigatorConfig =
            serde_json::from_str(r#"{"crewPresetId":"cross-review"}"#).unwrap();
        let from_alias: NavigatorConfig =
            serde_json::from_str(r#"{"fleetPresetId":"cross-review"}"#).unwrap();
        assert_eq!(from_legacy, from_alias);
        let cfg_wire = serde_json::to_value(&from_alias).unwrap();
        assert_eq!(cfg_wire["crewPresetId"], "cross-review");
        assert!(cfg_wire.get("fleetPresetId").is_none());

        let settings_legacy: NavigatorSettings =
            serde_json::from_str(r#"{"defaultCrewPresetId":"cloud-parallel"}"#).unwrap();
        let settings_alias: NavigatorSettings =
            serde_json::from_str(r#"{"defaultFleetPresetId":"cloud-parallel"}"#).unwrap();
        assert_eq!(settings_legacy, settings_alias);
        let settings_wire = serde_json::to_value(&settings_alias).unwrap();
        assert_eq!(settings_wire["defaultCrewPresetId"], "cloud-parallel");
        assert!(settings_wire.get("defaultFleetPresetId").is_none());
    }

    #[test]
    fn navigator_config_name_backwards_compat_and_roundtrip() {
        let legacy: NavigatorConfig =
            serde_json::from_str(r#"{"avatar":"navigator_agent_01_glacier_blue"}"#).unwrap();
        assert_eq!(legacy.name, None);
        let legacy_wire = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_wire.get("name").is_none());

        let named: NavigatorConfig = serde_json::from_str(
            r#"{"name":"Captain Nova","avatar":"navigator_agent_14_cosmic_navy"}"#,
        )
        .unwrap();
        assert_eq!(named.name.as_deref(), Some("Captain Nova"));
        let named_wire = serde_json::to_value(&named).unwrap();
        assert_eq!(named_wire["name"], "Captain Nova");
        let roundtrip: NavigatorConfig = serde_json::from_value(named_wire).unwrap();
        assert_eq!(roundtrip, named);
    }

    #[test]
    fn normalize_navigator_name_handles_empty_multiline_control_and_utf8_truncation() {
        assert_eq!(normalize_navigator_name(None), None);
        assert_eq!(normalize_navigator_name(Some("")), None);
        assert_eq!(normalize_navigator_name(Some("   \t\n\r\x07\x1b  ")), None);
        assert_eq!(
            normalize_navigator_name(Some("  Captain\n\t  Nova \r\n\x00 Prime  ")),
            Some("Captain Nova Prime".to_string())
        );

        // Multi-byte UTF-8 truncation at exact character boundary (48 chars).
        let accented = "é".repeat(60);
        let norm_accented = normalize_navigator_name(Some(&accented)).unwrap();
        assert_eq!(norm_accented.chars().count(), NAVIGATOR_NAME_MAX_CHARS);
        assert_eq!(norm_accented, "é".repeat(NAVIGATOR_NAME_MAX_CHARS));

        let emoji = "🚀".repeat(52);
        let norm_emoji = normalize_navigator_name(Some(&emoji)).unwrap();
        assert_eq!(norm_emoji.chars().count(), NAVIGATOR_NAME_MAX_CHARS);
        assert_eq!(norm_emoji, "🚀".repeat(NAVIGATOR_NAME_MAX_CHARS));

        // When truncation lands directly on a collapsed space at char #48, trailing space is trimmed.
        let boundary = format!("{} world", "a".repeat(NAVIGATOR_NAME_MAX_CHARS - 1));
        assert_eq!(
            normalize_navigator_name(Some(&boundary)),
            Some("a".repeat(NAVIGATOR_NAME_MAX_CHARS - 1))
        );

        // When truncation leaves room for space + 1 char, both are retained.
        let one_more = format!("{} world", "a".repeat(NAVIGATOR_NAME_MAX_CHARS - 2));
        assert_eq!(
            normalize_navigator_name(Some(&one_more)),
            Some(format!("{} w", "a".repeat(NAVIGATOR_NAME_MAX_CHARS - 2)))
        );
    }

    #[test]
    fn default_navigator_name_maps_all_sixteen_avatars_and_fallback() {
        let expected = [
            ("navigator_agent_01_glacier_blue", "Atlas"),
            ("navigator_agent_02_golden_amber", "Aurelia"),
            ("navigator_agent_03_lime_mint", "Mint"),
            ("navigator_agent_04_cyberpunk_violet", "Iris"),
            ("navigator_agent_05_sakura_pink", "Sakura"),
            ("navigator_agent_06_coral_sunset", "Sol"),
            ("navigator_agent_07_volcanic_ruby", "Ember"),
            ("navigator_agent_08_ocean_teal", "Reef"),
            ("navigator_agent_09_cyber_charcoal", "Onyx"),
            ("navigator_agent_10_steampunk_bronze", "Brass"),
            ("navigator_agent_11_lavender_sky", "Luna"),
            ("navigator_agent_12_forest_moss", "Fern"),
            ("navigator_agent_13_snow_white", "Polar"),
            ("navigator_agent_14_cosmic_navy", "Vega"),
            ("navigator_agent_15_autumn_amber", "Maple"),
            ("navigator_agent_16_matrix_green", "Neo"),
        ];
        assert_eq!(NAVIGATOR_AVATARS.len(), expected.len());
        for ((slug, _), (expected_slug, expected_name)) in NAVIGATOR_AVATARS.iter().zip(expected) {
            assert_eq!(*slug, expected_slug);
            assert_eq!(default_navigator_name(slug), expected_name);
        }
        assert_eq!(default_navigator_name(""), "Navigator");
        assert_eq!(default_navigator_name("unknown_avatar"), "Navigator");
    }

    #[test]
    fn navigator_config_accent_hue_backwards_compat_roundtrip_and_normalize() {
        let legacy: NavigatorConfig =
            serde_json::from_str(r#"{"avatar":"navigator_agent_01_glacier_blue"}"#).unwrap();
        assert_eq!(legacy.accent_hue, None);
        let legacy_wire = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_wire.get("accentHue").is_none());

        let tinted: NavigatorConfig = serde_json::from_str(
            r#"{"name":"Captain Nova","accentHue":215,"avatar":"navigator_agent_14_cosmic_navy"}"#,
        )
        .unwrap();
        assert_eq!(tinted.accent_hue, Some(215));
        let tinted_wire = serde_json::to_value(&tinted).unwrap();
        assert_eq!(tinted_wire["accentHue"], 215);
        let roundtrip: NavigatorConfig = serde_json::from_value(tinted_wire).unwrap();
        assert_eq!(roundtrip, tinted);

        assert_eq!(normalize_navigator_hue(None), None);
        assert_eq!(normalize_navigator_hue(Some(0)), Some(0));
        assert_eq!(normalize_navigator_hue(Some(359)), Some(359));
        assert_eq!(normalize_navigator_hue(Some(360)), Some(0));
        assert_eq!(normalize_navigator_hue(Some(725)), Some(5));
    }

    #[test]
    fn mission_board_compact_digest_handles_multibyte_utf8_commit_sha() {
        let make_task = |id: &str, verdict: ReviewVerdict, commit_sha: &str| MissionTask {
            id: id.into(),
            title: format!("Task {id}"),
            status: MissionTaskStatus::Reviewing,
            harness: Some(HarnessId::Codex),
            review: Some(ReviewRecord {
                reviewer_chat_id: "rev-1".into(),
                harness: HarnessId::ClaudeCode,
                commit_sha: commit_sha.into(),
                verdict,
                summary: None,
                reviewed_at: Utc::now(),
            }),
            ..Default::default()
        };

        let board = MissionBoard {
            mission_id: "m-utf8".into(),
            wave: 1,
            goal: "Verify UTF-8 safe commit truncation".into(),
            status: MissionStatus::Active,
            tasks: vec![
                make_task("t1", ReviewVerdict::Approved, "abc🎉defgh"),
                make_task("t2", ReviewVerdict::ChangesRequested, "abcd🎉efgh"),
                make_task("t3", ReviewVerdict::Approved, "éééééééé"),
                make_task("t4", ReviewVerdict::Approved, "1234567890abcdef"),
                make_task("t5", ReviewVerdict::Approved, "short"),
            ],
            ..Default::default()
        };

        let digest = board.compact_digest();
        assert!(digest.contains("review=Approved@abc🎉def)"), "{digest}");
        assert!(
            digest.contains("review=ChangesRequested@abcd🎉ef)"),
            "{digest}"
        );
        assert!(digest.contains("review=Approved@ééééééé)"), "{digest}");
        assert!(digest.contains("review=Approved@1234567)"), "{digest}");
        assert!(digest.contains("review=Approved@short)"), "{digest}");
    }
}
