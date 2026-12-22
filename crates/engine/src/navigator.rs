//! Cielon Navigator: profile-scoped Crew Presets, guardrail enforcement,
//! system-instruction formatting, anomaly detection, and Mission Board events.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use zeron_proto::{
    AccessMode, AnomalyKind, Chat, CrewHarnessEligibility, CrewPreset, HarnessId, LandMode,
    MissionBoard, MissionPauseReason, MissionStatus, MissionTaskStatus, NavigatorConfig,
    NavigatorSettings, NavigatorWritePolicy, WorkerAccessPolicy,
};

use crate::EngineError;

const FILE_NAME: &str = "navigator-settings.json";
const MAX_STORED_PRESETS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigatorWritePhase {
    /// Strictly read-only while tasks/workers are active or unlanded (or before the mission's
    /// first changes land). Prevents dirty-tree merge races and preserves delegation-first flow.
    ReadOnlyDelegated,
    /// Direct edits, verification builds/tests, and git commit/push are unlocked on the target
    /// checkout (respecting the chat's Access pill): all tasks are terminal with at least one
    /// landed task (or completed mission) and zero active workers.
    WritableQuiescent,
}

impl NavigatorWritePhase {
    pub fn is_writable(self) -> bool {
        matches!(self, Self::WritableQuiescent)
    }
}

/// Computes whether a Navigator chat should run read-only or with direct write access unlocked
/// on the target checkout for the upcoming turn.
pub fn navigator_write_phase(
    policy: NavigatorWritePolicy,
    board: Option<&MissionBoard>,
    open_children: usize,
) -> NavigatorWritePhase {
    if policy == NavigatorWritePolicy::ReadOnly || open_children > 0 {
        return NavigatorWritePhase::ReadOnlyDelegated;
    }
    let Some(board) = board else {
        return NavigatorWritePhase::ReadOnlyDelegated;
    };
    if board.status == MissionStatus::PausedGuardrail {
        return NavigatorWritePhase::ReadOnlyDelegated;
    }
    if board.tasks.is_empty() {
        return if board.status == MissionStatus::Completed {
            NavigatorWritePhase::WritableQuiescent
        } else {
            NavigatorWritePhase::ReadOnlyDelegated
        };
    }
    if !board.tasks.iter().all(|t| t.status.is_terminal()) {
        return NavigatorWritePhase::ReadOnlyDelegated;
    }
    let has_landed_or_completed = board.status == MissionStatus::Completed
        || board
            .tasks
            .iter()
            .any(|t| t.status == MissionTaskStatus::Landed);
    if has_landed_or_completed {
        NavigatorWritePhase::WritableQuiescent
    } else {
        NavigatorWritePhase::ReadOnlyDelegated
    }
}

#[derive(Debug, Clone)]
pub struct EffectiveNavigatorConfig {
    pub crew_preset: CrewPreset,
    pub worker_access: WorkerAccessPolicy,
    pub require_reviewer: bool,
    pub max_concurrent_workers: u32,
    pub max_retries_per_task: u32,
    pub max_depth: u8,
    pub stall_timeout_secs: u64,
    pub error_loop_threshold: u32,
    pub soft_budget_usd: Option<f64>,
    pub write_policy: NavigatorWritePolicy,
    pub read_only_navigator: bool,
    pub land_mode: LandMode,
}

impl EffectiveNavigatorConfig {
    pub fn resolve_worker_access(
        &self,
        role: Option<&str>,
        navigator_access: AccessMode,
    ) -> AccessMode {
        role.and_then(|name| self.crew_preset.role_spec(name))
            .and_then(|spec| spec.worker_access)
            .unwrap_or(self.worker_access)
            .resolve(navigator_access)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewHarnessStatus {
    pub harness: HarnessId,
    pub display_name: String,
    pub installed: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub connected: bool,
    pub headroom: HeadroomTier,
    pub headroom_note: Option<String>,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewModelInfo {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    #[serde(default)]
    pub default: bool,
}

fn default_true() -> bool {
    true
}

/// ListCrew enriches the lightweight session status without loading catalogs during prompt assembly.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewHarnessDetails {
    #[serde(flatten)]
    pub status: CrewHarnessStatus,
    #[serde(default)]
    pub model_details: Vec<CrewModelInfo>,
    #[serde(default = "default_true")]
    pub allowed_by_preset: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HeadroomTier {
    Healthy,
    Low,
    Exhausted,
    Unknown,
}

impl HeadroomTier {
    pub fn as_str(self) -> &'static str {
        match self {
            HeadroomTier::Healthy => "healthy",
            HeadroomTier::Low => "low",
            HeadroomTier::Exhausted => "exhausted",
            HeadroomTier::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewSnapshot {
    pub preset: CrewPreset,
    pub available_presets: Vec<CrewPreset>,
    pub harnesses: Vec<CrewHarnessDetails>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_worker_access: Option<AccessMode>,
    pub worker_access: WorkerAccessPolicy,
    pub require_reviewer: bool,
    pub max_concurrent_workers: u32,
    pub max_retries_per_task: u32,
    pub max_depth: u8,
    pub soft_budget_usd: Option<f64>,
    pub land_mode: LandMode,
    #[serde(default)]
    pub write_policy: NavigatorWritePolicy,
    pub cloud_available: bool,
}

#[derive(Clone)]
pub struct NavigatorStore {
    inner: Arc<Inner>,
}

struct Inner {
    path: PathBuf,
    settings: Mutex<NavigatorSettings>,
    settings_changed: watch::Sender<u64>,
    mission_changed: broadcast::Sender<String>,
    board_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    registration_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl NavigatorStore {
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join(FILE_NAME);
        let settings = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<NavigatorSettings>(&bytes) {
                Ok(parsed) => parsed.sanitized(),
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "failed to parse navigator-settings.json; falling back to defaults"
                    );
                    NavigatorSettings::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                NavigatorSettings::default()
            }
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "failed to read navigator-settings.json; falling back to defaults"
                );
                NavigatorSettings::default()
            }
        };
        let (settings_changed, _) = watch::channel(0u64);
        let (mission_changed, _) = broadcast::channel(128);
        Self {
            inner: Arc::new(Inner {
                path,
                settings: Mutex::new(settings),
                settings_changed,
                mission_changed,
                board_locks: Mutex::new(HashMap::new()),
                registration_locks: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn settings(&self) -> NavigatorSettings {
        lock(&self.inner.settings).clone()
    }

    pub fn set_settings(
        &self,
        mut next: NavigatorSettings,
    ) -> Result<NavigatorSettings, EngineError> {
        next.presets.truncate(MAX_STORED_PRESETS);
        let next = next.sanitized();
        let mut guard = lock(&self.inner.settings);
        self.persist(&next)?;
        *guard = next.clone();
        drop(guard);
        let _ = self.inner.settings_changed.send_modify(|n| *n += 1);
        Ok(next)
    }

    pub fn subscribe_settings(&self) -> watch::Receiver<u64> {
        self.inner.settings_changed.subscribe()
    }

    pub fn notify_mission_changed(&self, chat_id: &str) {
        let _ = self.inner.mission_changed.send(chat_id.to_string());
    }

    pub fn subscribe_mission(&self) -> broadcast::Receiver<String> {
        self.inner.mission_changed.subscribe()
    }

    /// Returns a per-chat mutex for serializing Mission Board read-modify-write mutations.
    pub fn board_lock(&self, chat_id: &str) -> Arc<Mutex<()>> {
        let mut locks = lock(&self.inner.board_locks);
        locks
            .entry(chat_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Returns a per-root-navigator mutex for serializing worker guardrail checks
    /// and delegation registration so parallel dispatches cannot race past caps.
    pub fn registration_lock(&self, root_nav_id: &str) -> Arc<Mutex<()>> {
        let mut locks = lock(&self.inner.registration_locks);
        locks
            .entry(root_nav_id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn effective(&self, chat_nav: Option<&NavigatorConfig>) -> EffectiveNavigatorConfig {
        let global = self.settings();
        let preset_id = chat_nav.and_then(|c| c.crew_preset_id.as_deref());
        let crew_preset = global.resolve_preset(preset_id);
        let worker_access = chat_nav
            .and_then(|c| c.worker_access)
            .or(crew_preset.worker_access)
            .unwrap_or(global.default_worker_access);
        let require_reviewer = chat_nav
            .and_then(|c| c.require_reviewer)
            .unwrap_or(global.default_require_reviewer || crew_preset.require_reviewer);
        let max_concurrent_workers = chat_nav
            .and_then(|c| c.max_concurrent_workers)
            .or(crew_preset.max_concurrent_workers)
            .unwrap_or(global.max_concurrent_workers)
            .clamp(1, 12);
        let max_retries_per_task = chat_nav
            .and_then(|c| c.max_retries_per_task)
            .unwrap_or(global.max_retries_per_task)
            .clamp(1, 10);
        let max_depth = chat_nav
            .and_then(|c| c.max_depth)
            .or(crew_preset.max_depth)
            .unwrap_or(global.max_depth)
            .clamp(1, 3);
        let soft_budget_usd = chat_nav
            .and_then(|c| c.soft_budget_usd)
            .or(global.soft_budget_usd)
            .filter(|v| v.is_finite() && *v > 0.0);
        let write_policy = chat_nav
            .and_then(|c| c.write_policy)
            .unwrap_or(global.default_write_policy);
        EffectiveNavigatorConfig {
            crew_preset,
            worker_access,
            require_reviewer,
            max_concurrent_workers,
            max_retries_per_task,
            max_depth,
            stall_timeout_secs: global.stall_timeout_secs,
            error_loop_threshold: global.error_loop_threshold,
            soft_budget_usd,
            write_policy,
            read_only_navigator: write_policy == NavigatorWritePolicy::ReadOnly,
            land_mode: global.land_mode,
        }
    }

    fn persist(&self, settings: &NavigatorSettings) -> Result<(), EngineError> {
        let parent = self
            .inner
            .path
            .parent()
            .ok_or_else(|| EngineError::Other("navigator settings path has no parent".into()))?;
        std::fs::create_dir_all(parent)?;
        let tmp = parent.join(format!(".{FILE_NAME}.{}.tmp", uuid::Uuid::new_v4()));
        let bytes = serde_json::to_vec_pretty(settings)
            .map_err(|e| EngineError::Other(format!("encode navigator settings: {e}")))?;
        if let Err(err) = std::fs::write(&tmp, bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(err) = std::fs::rename(&tmp, &self.inner.path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }
}

/// Computes delegation depth of `chat_id` by walking `parent_chat_id` links (0 = root chat).
/// Protects against cycles.
pub fn chat_depth(chats: &[Chat], chat_id: &str) -> u8 {
    let mut depth = 0u8;
    let mut cur = chat_id;
    let mut seen = HashSet::new();
    while seen.insert(cur.to_string()) {
        let Some(chat) = chats.iter().find(|c| c.id == cur) else {
            break;
        };
        let Some(parent) = chat.parent_chat_id.as_deref() else {
            break;
        };
        depth = depth.saturating_add(1);
        cur = parent;
    }
    depth
}

/// Finds the root ancestor Navigator chat (if `chat_id` is a Navigator or a descendant of one).
pub fn root_navigator_chat<'a>(chats: &'a [Chat], chat_id: &str) -> Option<&'a Chat> {
    let mut cur = chat_id;
    let mut seen = HashSet::new();
    let mut top_nav: Option<&'a Chat> = None;
    while seen.insert(cur.to_string()) {
        let chat = chats.iter().find(|c| c.id == cur)?;
        if chat.is_navigator() {
            top_nav = Some(chat);
        }
        match chat.parent_chat_id.as_deref() {
            Some(parent) => cur = parent,
            None => break,
        }
    }
    top_nav
}

/// Sums recorded estimated USD cost across a root chat and all its descendants.
pub fn tree_spent_usd(chats: &[Chat], root_chat_id: &str) -> f64 {
    let mut included: HashSet<&str> = HashSet::new();
    included.insert(root_chat_id);
    loop {
        let before = included.len();
        for chat in chats {
            if let Some(parent) = chat.parent_chat_id.as_deref()
                && included.contains(parent)
            {
                included.insert(chat.id.as_str());
            }
        }
        if included.len() == before {
            break;
        }
    }
    chats
        .iter()
        .filter(|c| included.contains(c.id.as_str()))
        .filter_map(|c| c.api_usage.as_ref())
        .map(|u| {
            u.models
                .values()
                .map(|m| m.cost_nanos as f64 / 1_000_000_000.0)
                .sum::<f64>()
        })
        .filter(|v| v.is_finite() && *v > 0.0)
        .sum()
}

/// Returns all Navigator chat IDs in the tree rooted at `root_nav_id` (including `root_nav_id`
/// itself and any nested sub-Navigator descendants).
pub fn navigator_tree_chat_ids<'a>(chats: &'a [Chat], root_nav_id: &'a str) -> Vec<&'a str> {
    let mut included: HashSet<&str> = HashSet::new();
    included.insert(root_nav_id);
    loop {
        let before = included.len();
        for chat in chats {
            if let Some(parent) = chat.parent_chat_id.as_deref()
                && included.contains(parent)
            {
                included.insert(chat.id.as_str());
            }
        }
        if included.len() == before {
            break;
        }
    }
    let mut out = vec![root_nav_id];
    for chat in chats {
        if chat.id != root_nav_id
            && included.contains(chat.id.as_str())
            && chat.is_navigator()
        {
            out.push(chat.id.as_str());
        }
    }
    out
}

pub fn check_crew_harness_and_role_limits(
    preset: &CrewPreset,
    harness: HarnessId,
    role: &str,
    active: usize,
) -> Result<(), String> {
    if !preset.allows_harness(harness) {
        return Err(format!(
            "Crew {} disallows {}. Choose an allowed harness.",
            preset.name,
            harness.as_str()
        ));
    }
    if !preset.is_known_role(role) {
        return Err(format!(
            "Unknown role '{role}' in crew {}. Use a built-in role or declare the custom role in the active crew preset.",
            preset.name
        ));
    }
    if let Some(spec) = preset.role_spec(role) {
        if !spec.enabled {
            return Err(format!("Role {role} is disabled in crew {}.", preset.name));
        }
        if let Some(cap) = spec.max_threads
            && active >= cap as usize
        {
            return Err(format!(
                "Role {role} has reached maxThreads={cap}. Wait for a worker to finish."
            ));
        }
    }
    Ok(())
}

/// Deterministic engine guardrail check before launching a new worker task.
pub fn check_dispatch_guardrails(
    cfg: &EffectiveNavigatorConfig,
    board: Option<&MissionBoard>,
    active_workers: u32,
    caller_depth: u8,
    spent_usd: f64,
    task_id: Option<&str>,
) -> Result<(), MissionPauseReason> {
    if caller_depth >= cfg.max_depth {
        return Err(MissionPauseReason::DepthLimit {
            max_depth: cfg.max_depth,
        });
    }
    if active_workers >= cfg.max_concurrent_workers {
        return Err(MissionPauseReason::ConcurrencyCap {
            limit: cfg.max_concurrent_workers,
        });
    }
    if let (Some(board), Some(tid)) = (board, task_id)
        && let Some(task) = board.task(tid)
    {
        let limit = if task.max_attempts > 0 {
            task.max_attempts
        } else {
            cfg.max_retries_per_task
        };
        if task.attempts >= limit {
            return Err(MissionPauseReason::RetryLimit {
                task_id: tid.to_string(),
                attempts: task.attempts,
            });
        }
    }
    if let Some(cap) = cfg.soft_budget_usd
        && spent_usd >= cap
    {
        return Err(MissionPauseReason::SoftBudget {
            spent_usd: (spent_usd * 1000.0).round() / 1000.0,
            cap_usd: cap,
        });
    }
    Ok(())
}

/// Classifies whether a worker error/failure text indicates a rate-limit or auth/quota anomaly
/// that warrants automatic Crew failover.
pub fn classify_failure_anomaly(error_text: &str) -> Option<(AnomalyKind, String)> {
    let lower = error_text.to_ascii_lowercase();
    if lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("429")
        || lower.contains("quota")
        || lower.contains("overloaded")
        || lower.contains("too many requests")
        || lower.contains("usage limit")
        || lower.contains("credit") && lower.contains("exhausted")
    {
        return Some((
            AnomalyKind::RateLimit,
            "Provider rate limit or quota hit; consider failing over this task (reusing its worktree) to the next healthy harness in your Crew.".to_string(),
        ));
    }
    if lower.contains("context window")
        || lower.contains("context_length_exceeded")
        || lower.contains("maximum context length")
    {
        return Some((
            AnomalyKind::ContextPressure,
            "Worker hit context window limits; spawn a fresh worker reusing the same worktree with a concise handoff summary.".to_string(),
        ));
    }
    None
}

fn describe_target(t: &zeron_proto::AgentTarget) -> String {
    use zeron_proto::ExecutionTarget;
    let mut label = t.harness.as_str().to_owned();
    if let Some(model) = &t.model {
        label.push_str(&format!(":{model}"));
    }
    if let Some(level) = t.reasoning {
        label.push_str(&format!(" (reasoning={level:?})").to_lowercase());
    }
    match &t.target {
        ExecutionTarget::Cloud => label.push_str("@cloud"),
        ExecutionTarget::Device { device_id } => label.push_str(&format!("@device:{device_id}")),
        ExecutionTarget::SameHost => {}
    }
    label
}

/// Builds the dedicated Navigator system instructions injected alongside Cielon's CLI/MCP prompt.
pub fn format_navigator_instructions(
    cfg: &EffectiveNavigatorConfig,
    board: Option<&MissionBoard>,
    harnesses: &[CrewHarnessStatus],
    phase: NavigatorWritePhase,
) -> String {
    let mut out = String::new();
    out.push_str("\n\n<navigator-role>\n");
    out.push_str("You are a Cielon Navigator — an autonomous mission orchestrator.\n");
    match (cfg.write_policy, phase) {
        (_, NavigatorWritePhase::WritableQuiescent) => {
            out.push_str(
                "EXECUTION BOUNDARY (QUIESCENT — DIRECT WRITE UNLOCKED): All mission tasks are landed on the target branch with zero active workers. Direct file edits, final verification builds/tests, and git commit/push are unlocked on this checkout (bounded by this chat's Access pill). For substantial new multi-file or parallel work, start a new wave on the Mission Board (`mission_plan`) and delegate to Crew workers via `create_chat` / `create_chats` (read-only protection automatically re-engages while workers run).\n",
            );
        }
        (NavigatorWritePolicy::WhenQuiescent, NavigatorWritePhase::ReadOnlyDelegated) => {
            out.push_str(
                "EXECUTION BOUNDARY (DELEGATING — READ-ONLY): You are READ-ONLY while planning or while worker tasks/unlanded branches are active. Read files, search code, and inspect git status/diffs locally to plan and verify accurately, and delegate code edits and mutating test/build work to worker chats via `create_chat` / `create_chats`. Once all mission tasks are landed on the target branch with zero active workers, direct write/verification access unlocks automatically on your next turn.\n",
            );
        }
        (NavigatorWritePolicy::ReadOnly, NavigatorWritePhase::ReadOnlyDelegated) => {
            out.push_str(
                "EXECUTION BOUNDARY: You are strictly READ-ONLY. You may read files, search code, and inspect git status/diffs locally to plan and verify accurately, but NEVER edit source files or run mutating commands directly. Delegate all code edits and mutating test/build work to worker chats via `create_chat` / `create_chats`.\n",
            );
        }
    }
    out.push_str("OPERATING CADENCE:\n");
    out.push_str(
        "1. Act autonomously from message 1: inspect only what you need, record a clear plan on the Mission Board (`mission_plan`), and immediately dispatch workers.\n",
    );
    out.push_str(
        "2. Reuse workers in their worktrees across review/fix waves via `send_message`; use `isolation: \"auto\"` (2+ concurrent writers automatically receive isolated managed worktrees; read-only scouts/reviewers share the checkout).\n",
    );
    out.push_str(
        "3. After dispatching, end your turn so you sleep with zero idle token burn; Cielon wakes you on completions, worker questions, stalls, or provider rate limits.\n",
    );
    if cfg.require_reviewer {
        if cfg.crew_preset.cross_harness_review {
            out.push_str(
                "4. REVIEW GATE (REQUIRED, CROSS-HARNESS): Before calling `mission_land` on any code-modifying task, dispatch an independent read-only Reviewer worker on a different harness than the implementer to audit the worker's exact HEAD commit and record its verdict via `mission_update`. Loop fixes on rejection.\n",
            );
        } else {
            out.push_str(
                "4. REVIEW GATE (REQUIRED): Before calling `mission_land` on any code-modifying task, dispatch an independent read-only Reviewer worker (same or different harness) to audit the worker's exact HEAD commit and record its verdict via `mission_update`. Loop fixes on rejection.\n",
            );
        }
    } else {
        out.push_str(
            "4. VERIFICATION: Always inspect actual diffs and verify test results before calling `mission_land`.\n",
        );
    }
    out.push_str(
        "5. LANDING: Call `mission_land` to merge verified worker branches cleanly into the target checkout (clean landed worktrees hibernate automatically with recovery refs). If `mission_land` reports conflicts, spawn a focused Integrator worker to resolve them and re-verify.\n",
    );
    out.push_str(
        "6. ESCALATIONS: Answer technical/spec worker questions via `respond_to_input`. Escalate genuine product ambiguity to the user. NEVER try to approve tool/command permissions — those always surface directly to the user.\n",
    );
    out.push_str(&format!(
        "GUARDRAILS: Crew={} | WorkerAccess={} | ReviewerRequired={} | CrossHarnessReview={} | MaxConcurrent={} | MaxRetries={} | MaxDepth={} | LandMode={:?}",
        cfg.crew_preset.name,
        cfg.worker_access.label(),
        cfg.require_reviewer,
        cfg.crew_preset.cross_harness_review,
        cfg.max_concurrent_workers,
        cfg.max_retries_per_task,
        cfg.max_depth,
        cfg.land_mode,
    ));
    if let Some(budget) = cfg.soft_budget_usd {
        out.push_str(&format!(" | SoftBudget=${budget:.2}"));
    }
    out.push('\n');

    let preset = &cfg.crew_preset;
    if !preset.allow_harnesses.is_empty() || !preset.deny_harnesses.is_empty() {
        let names = |pool: &[HarnessId]| {
            pool.iter()
                .map(|h| h.as_str())
                .collect::<Vec<_>>()
                .join(",")
        };
        out.push_str(&format!(
            "HARNESS POLICY: allow=[{}] (empty means all), deny=[{}] (takes priority)\n",
            names(&preset.allow_harnesses),
            names(&preset.deny_harnesses)
        ));
    }
    if let Some(target) = &preset.default_navigator {
        out.push_str(&format!("DEFAULT NAVIGATOR: {}\n", describe_target(target)));
    }
    if !harnesses.is_empty() {
        out.push_str("CONNECTED CREW HARNESSES:\n");
        for h in harnesses {
            if !preset.is_eligible_crew_harness(CrewHarnessEligibility {
                harness: h.harness,
                installed: h.installed,
                enabled: h.enabled,
                connected: h.connected,
            }) {
                continue;
            }
            let status = if h.connected {
                "connected"
            } else {
                "not-signed-in"
            };
            out.push_str(&format!(
                "- {} ({status}, headroom={}",
                h.harness.as_str(),
                h.headroom.as_str()
            ));
            if let Some(note) = &h.headroom_note {
                out.push_str(&format!(": {note}"));
            }
            out.push_str(")\n");
        }
    }

    if !cfg.crew_preset.roles.is_empty() {
        out.push_str("CREW ROLES:\n");
        for role in &cfg.crew_preset.roles {
            if !role.enabled {
                out.push_str(&format!("- {}: disabled (do not dispatch)\n", role.role));
                continue;
            }
            let prefs: Vec<String> = role
                .preferred
                .iter()
                .filter(|t| preset.allows_harness(t.harness))
                .map(describe_target)
                .collect();
            let limit = role
                .max_threads
                .map(|n| format!(", max_threads={n}"))
                .unwrap_or_default();
            let access = role
                .worker_access
                .map(|policy| format!(", access={}", policy.label()))
                .unwrap_or_default();
            let pref_str = if prefs.is_empty() {
                "auto".to_string()
            } else {
                prefs.join(" -> ")
            };
            out.push_str(&format!(
                "- {} (prefer: {}, isolation: {:?}{limit}{access}): {}\n",
                role.role, pref_str, role.default_isolation, role.description
            ));
        }
    }

    if let Some(board) = board {
        out.push_str(&board.compact_digest());
        out.push('\n');
    } else {
        out.push_str(&format!(
            "No Mission Board yet for this session (timestamp {}). Call `mission_plan` as soon as you scope the tasks.\n",
            Utc::now().to_rfc3339()
        ));
    }
    out.push_str("</navigator-role>");
    out
}

/// Sets a Mission Board into `PausedGuardrail` state if not already stopped/completed.
/// Returns a strictly monotonic Mission Board `updated_at` timestamp so
/// optimistic concurrency checks always distinguish sequential updates.
pub fn next_board_timestamp(prev: Option<chrono::DateTime<Utc>>) -> chrono::DateTime<Utc> {
    let now = Utc::now();
    match prev {
        Some(prev) if now <= prev => prev + chrono::Duration::nanoseconds(1),
        _ => now,
    }
}

pub fn apply_guardrail_pause(board: &mut MissionBoard, reason: MissionPauseReason) {
    board.status = MissionStatus::PausedGuardrail;
    board.pause_reason = Some(reason);
    board.updated_at = next_board_timestamp(Some(board.updated_at));
}

/// Enforces `RetryLimit` and accounts for a new attempt when a `Steer` command on a
/// Navigator child worker does not genuinely steer an active turn (held until turn end
/// or started as a new turn). Returns `Ok(true)` if the board changed, `Ok(false)` if
/// `child_chat_id` is not bound on this board, or `Err(reason)` after pausing `board`.
pub fn apply_steer_fallback_accounting(
    board: &mut MissionBoard,
    child_chat_id: &str,
    max_retries_per_task: u32,
) -> Result<bool, MissionPauseReason> {
    let Some(task_idx) = board.tasks.iter().position(|t| {
        t.worker_chat_id.as_deref() == Some(child_chat_id)
            || t.reviewer_chat_id.as_deref() == Some(child_chat_id)
    }) else {
        return Ok(false);
    };
    let is_reviewer = board.tasks[task_idx].reviewer_chat_id.as_deref() == Some(child_chat_id);
    let now = Utc::now();
    if is_reviewer {
        board.tasks[task_idx].status = zeron_proto::MissionTaskStatus::Reviewing;
        board.tasks[task_idx].updated_at = now;
        board.updated_at = next_board_timestamp(Some(board.updated_at));
        return Ok(true);
    }
    let max_attempts = if board.tasks[task_idx].max_attempts > 0 {
        board.tasks[task_idx].max_attempts
    } else {
        max_retries_per_task
    };
    if board.tasks[task_idx].attempts >= max_attempts {
        let reason = MissionPauseReason::RetryLimit {
            task_id: board.tasks[task_idx].id.clone(),
            attempts: board.tasks[task_idx].attempts,
        };
        apply_guardrail_pause(board, reason.clone());
        return Err(reason);
    }
    board.tasks[task_idx].attempts = board.tasks[task_idx].attempts.saturating_add(1);
    board.tasks[task_idx].status = zeron_proto::MissionTaskStatus::Running;
    board.tasks[task_idx].worktree_hibernated = false;
    board.tasks[task_idx].updated_at = now;
    board.updated_at = next_board_timestamp(Some(board.updated_at));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeron_proto::{ChatKind, MissionTask, MissionTaskStatus};

    #[tokio::test]
    async fn cached_crew_models_and_flat_snapshot() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = root.join("model-catalogs/codex");
        std::fs::create_dir_all(&dir).unwrap();
        for (id, schema, time) in [("recent", 3, 10), ("stale", 3, 1), ("invalid", 0, 20)] {
            let saved = serde_json::json!({"schema_version":schema,"fetched_at":time,
                "catalog":[{"id":id,"label":"Example","reasoningLevels":["high"]}]});
            std::fs::write(dir.join(format!("{id}.json")), saved.to_string()).unwrap();
        }
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        let models = crate::model_catalogs::peek_cached(&root, HarnessId::Codex).await;
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "recent");
        let legacy = serde_json::json!({"harness":"codex","displayName":"Codex","installed":true,
            "connected":true,"headroom":"healthy","models":["recent"]});
        let row: CrewHarnessDetails = serde_json::from_value(legacy).unwrap();
        let wire = serde_json::to_value(row).unwrap();
        assert_eq!(wire["harness"], "codex");
        assert_eq!(wire["allowedByPreset"], true);
        assert_eq!(wire["modelDetails"], serde_json::json!([]));
    }

    #[test]
    fn cross_review_requires_review_unless_explicitly_disabled() {
        let store =
            NavigatorStore::open(&std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        let mut cfg = NavigatorConfig {
            crew_preset_id: Some("cross-review".into()),
            require_reviewer: None,
            ..Default::default()
        };
        assert!(store.effective(Some(&cfg)).require_reviewer);
        cfg.require_reviewer = Some(false);
        assert!(!store.effective(Some(&cfg)).require_reviewer);
    }

    #[test]
    fn role_policy_overrides_chat_and_inherit_tracks_live_access() {
        let store =
            NavigatorStore::open(&std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        let mut preset = store.settings().resolve_preset(None);
        preset.worker_access = Some(WorkerAccessPolicy::Auto);
        let role = preset
            .roles
            .iter_mut()
            .find(|r| r.role == "implementer")
            .unwrap();
        role.worker_access = Some(WorkerAccessPolicy::Supervised);
        lock(&store.inner.settings).presets.push(preset);
        let cfg = store.effective(Some(&NavigatorConfig {
            worker_access: Some(WorkerAccessPolicy::Inherit),
            read_only_navigator: false,
            ..Default::default()
        }));
        assert_eq!(cfg.write_policy, NavigatorWritePolicy::WhenQuiescent);
        assert!(!cfg.read_only_navigator);
        for live in [AccessMode::FullAccess, AccessMode::Supervised] {
            assert_eq!(cfg.resolve_worker_access(None, live), live);
            assert_eq!(cfg.resolve_worker_access(Some("tester"), live), live);
            assert_eq!(
                cfg.resolve_worker_access(Some("Implementer"), live),
                AccessMode::Supervised
            );
        }
        let prompt = format_navigator_instructions(
            &cfg,
            None,
            &[],
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        assert!(prompt.contains("WorkerAccess=Match Navigator"));
        assert!(prompt.contains("access=Supervised"));
        assert!(prompt.contains("DELEGATING — READ-ONLY"));
        let unlocked_prompt = format_navigator_instructions(
            &cfg,
            None,
            &[],
            NavigatorWritePhase::WritableQuiescent,
        );
        assert!(unlocked_prompt.contains("QUIESCENT — DIRECT WRITE UNLOCKED"));
        let mut fixed = store.effective(Some(&NavigatorConfig::default()));
        assert_eq!(
            fixed.resolve_worker_access(None, AccessMode::Supervised),
            AccessMode::Auto
        );
        fixed
            .crew_preset
            .roles
            .iter_mut()
            .find(|r| r.role == "implementer")
            .unwrap()
            .worker_access = Some(WorkerAccessPolicy::Inherit);
        assert_eq!(
            fixed.resolve_worker_access(Some("implementer"), AccessMode::FullAccess),
            AccessMode::FullAccess
        );
    }

    #[test]
    fn crew_precedence_policy_and_instructions() {
        let store =
            NavigatorStore::open(&std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        let mut global = NavigatorSettings {
            max_depth: 1,
            max_concurrent_workers: 7,
            default_worker_access: WorkerAccessPolicy::Supervised,
            ..Default::default()
        };
        *lock(&store.inner.settings) = global.clone();
        let g = store.effective(None);
        assert_eq!(
            (g.max_depth, g.max_concurrent_workers, g.worker_access),
            (1, 7, WorkerAccessPolicy::Supervised)
        );
        global.presets.push(serde_json::from_value(serde_json::json!({
            "id":"auto-crew","name":"Test","denyHarnesses":["mock"],"maxDepth":2,
            "maxConcurrentWorkers":4,"workerAccess":"auto-accept-edits",
            "defaultNavigator":{"harness":"codex","target":{"kind":"device","deviceId":"dev"}},
            "roles":[{"role":"Scout","enabled":false},{"role":"tester","maxThreads":2,
            "preferred":[{"harness":"codex","model":"test","reasoning":"high","target":{"kind":"cloud"}}]}]
        })).unwrap());
        *lock(&store.inner.settings) = global;
        let cfg = store.effective(None);
        assert_eq!(
            (cfg.max_depth, cfg.max_concurrent_workers, cfg.worker_access),
            (2, 4, WorkerAccessPolicy::AutoAcceptEdits)
        );
        let c = store.effective(Some(&NavigatorConfig {
            max_depth: Some(3),
            max_concurrent_workers: Some(1),
            worker_access: Some(WorkerAccessPolicy::FullAccess),
            ..Default::default()
        }));
        assert_eq!(
            (c.max_depth, c.max_concurrent_workers, c.worker_access),
            (3, 1, WorkerAccessPolicy::FullAccess)
        );
        let check = |h, r, n| check_crew_harness_and_role_limits(&cfg.crew_preset, h, r, n);
        assert!(check(HarnessId::Mock, "tester", 0).is_err());
        assert!(check(HarnessId::Codex, "scout", 0).is_err());
        assert!(check(HarnessId::Codex, "tester", 1).is_ok());
        assert!(check(HarnessId::Codex, "tester", 2).is_err());
        let statuses = [HarnessId::Codex, HarnessId::Mock].map(|harness| CrewHarnessStatus {
            harness,
            display_name: String::new(),
            installed: true,
            enabled: harness != HarnessId::Mock,
            connected: true,
            headroom: HeadroomTier::Healthy,
            headroom_note: None,
            models: vec![],
        });
        let text = format_navigator_instructions(
            &cfg,
            None,
            &statuses,
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        for expected in [
            "HARNESS POLICY",
            "codex@device:dev",
            "- codex (connected",
            "codex:test (reasoning=high)@cloud",
            "max_threads=2",
            "Scout: disabled",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
        assert!(!text.contains("- mock (connected"));
    }

    #[test]
    fn guardrails_detect_depth_concurrency_retries_and_budget() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-test-{}", uuid::Uuid::new_v4())),
        );
        let cfg = store.effective(Some(&NavigatorConfig {
            max_concurrent_workers: Some(2),
            max_retries_per_task: Some(2),
            max_depth: Some(1),
            soft_budget_usd: Some(1.50),
            ..Default::default()
        }));

        assert!(matches!(
            check_dispatch_guardrails(&cfg, None, 0, 1, 0.0, None),
            Err(MissionPauseReason::DepthLimit { max_depth: 1 })
        ));
        assert!(matches!(
            check_dispatch_guardrails(&cfg, None, 2, 0, 0.0, None),
            Err(MissionPauseReason::ConcurrencyCap { limit: 2 })
        ));
        let board = MissionBoard {
            mission_id: "m1".into(),
            tasks: vec![MissionTask {
                id: "t1".into(),
                title: "Fix".into(),
                attempts: 2,
                max_attempts: 2,
                status: MissionTaskStatus::FixRequested,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(matches!(
            check_dispatch_guardrails(&cfg, Some(&board), 0, 0, 0.0, Some("t1")),
            Err(MissionPauseReason::RetryLimit { attempts: 2, .. })
        ));
        assert!(matches!(
            check_dispatch_guardrails(&cfg, Some(&board), 0, 0, 1.75, None),
            Err(MissionPauseReason::SoftBudget { .. })
        ));
        assert!(check_dispatch_guardrails(&cfg, Some(&board), 1, 0, 0.50, None).is_ok());
    }

    #[test]
    fn failure_anomaly_classifies_rate_limit_and_context() {
        let (kind, _) = classify_failure_anomaly("HTTP 429 Too Many Requests: rate limit exceeded")
            .expect("rate limit detected");
        assert_eq!(kind, AnomalyKind::RateLimit);
        let (kind, _) = classify_failure_anomaly("context_length_exceeded for model")
            .expect("context detected");
        assert_eq!(kind, AnomalyKind::ContextPressure);
        assert!(classify_failure_anomaly("assertion failed: 1 == 2").is_none());
    }

    #[test]
    fn tree_depth_and_cost_aggregate_descendants() {
        let now = Utc::now();
        let make = |id: &str, parent: Option<&str>, kind: ChatKind, usd: f64| Chat {
            id: id.into(),
            device_id: "d1".into(),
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
            room_gen: None,
            parent_chat_id: parent.map(str::to_owned),
            child_kind: None,
            sleep: None,
            api_usage: Some(Box::new({
                let mut u = zeron_proto::ChatUsage::default();
                u.models.insert(
                    "mock".into(),
                    zeron_proto::ApiUsage {
                        cost_nanos: (usd * 1_000_000_000.0) as u64,
                        ..Default::default()
                    },
                );
                u
            })),
            kind,
            navigator: None,
        };
        let chats = vec![
            make("nav", None, ChatKind::Navigator, 0.20),
            make("w1", Some("nav"), ChatKind::Standard, 0.35),
            make("w2", Some("w1"), ChatKind::Standard, 0.15),
            make("other", None, ChatKind::Standard, 9.99),
        ];
        assert_eq!(chat_depth(&chats, "nav"), 0);
        assert_eq!(chat_depth(&chats, "w1"), 1);
        assert_eq!(chat_depth(&chats, "w2"), 2);
        assert_eq!(
            root_navigator_chat(&chats, "w2").map(|c| c.id.as_str()),
            Some("nav")
        );
        assert!((tree_spent_usd(&chats, "nav") - 0.70).abs() < 1e-6);
    }

    #[test]
    fn write_phase_stays_read_only_while_active_and_unlocks_when_quiescent() {
        let task = |id: &str, status: MissionTaskStatus| MissionTask {
            id: id.into(),
            title: id.into(),
            status,
            ..Default::default()
        };
        let board_with = |status: MissionStatus, tasks: Vec<MissionTask>| MissionBoard {
            mission_id: "m1".into(),
            status,
            tasks,
            ..Default::default()
        };

        // Turn 1 (no board or empty active board): stay read-only so work is delegated first.
        assert_eq!(
            navigator_write_phase(NavigatorWritePolicy::WhenQuiescent, None, 0),
            NavigatorWritePhase::ReadOnlyDelegated
        );
        assert_eq!(
            navigator_write_phase(
                NavigatorWritePolicy::WhenQuiescent,
                Some(&board_with(MissionStatus::Active, vec![])),
                0
            ),
            NavigatorWritePhase::ReadOnlyDelegated
        );

        // Any active, planned, reviewing, or unlanded task keeps Navigator read-only.
        for non_terminal in [
            MissionTaskStatus::Planned,
            MissionTaskStatus::Running,
            MissionTaskStatus::AwaitingInput,
            MissionTaskStatus::Reviewing,
            MissionTaskStatus::FixRequested,
            MissionTaskStatus::Landing,
        ] {
            let b = board_with(
                MissionStatus::Active,
                vec![task("t1", MissionTaskStatus::Landed), task("t2", non_terminal)],
            );
            assert_eq!(
                navigator_write_phase(NavigatorWritePolicy::WhenQuiescent, Some(&b), 0),
                NavigatorWritePhase::ReadOnlyDelegated,
                "status {non_terminal:?} must keep Navigator read-only"
            );
        }

        // All tasks landed, but an open child delegation is still running -> stay read-only.
        let all_landed = board_with(
            MissionStatus::Active,
            vec![
                task("t1", MissionTaskStatus::Landed),
                task("t2", MissionTaskStatus::Landed),
            ],
        );
        assert_eq!(
            navigator_write_phase(NavigatorWritePolicy::WhenQuiescent, Some(&all_landed), 1),
            NavigatorWritePhase::ReadOnlyDelegated
        );

        // All tasks landed and zero active workers -> direct write unlocked on target branch!
        assert_eq!(
            navigator_write_phase(NavigatorWritePolicy::WhenQuiescent, Some(&all_landed), 0),
            NavigatorWritePhase::WritableQuiescent
        );

        // Guardrail pause keeps Navigator read-only even if prior tasks landed.
        let paused = board_with(
            MissionStatus::PausedGuardrail,
            vec![task("t1", MissionTaskStatus::Landed)],
        );
        assert_eq!(
            navigator_write_phase(NavigatorWritePolicy::WhenQuiescent, Some(&paused), 0),
            NavigatorWritePhase::ReadOnlyDelegated
        );

        // Cancelled-only tasks without Completed status stay read-only; Completed unlocks.
        let cancelled = board_with(
            MissionStatus::Active,
            vec![task("t1", MissionTaskStatus::Cancelled)],
        );
        assert_eq!(
            navigator_write_phase(NavigatorWritePolicy::WhenQuiescent, Some(&cancelled), 0),
            NavigatorWritePhase::ReadOnlyDelegated
        );
        let completed_empty = board_with(MissionStatus::Completed, vec![]);
        assert_eq!(
            navigator_write_phase(
                NavigatorWritePolicy::WhenQuiescent,
                Some(&completed_empty),
                0
            ),
            NavigatorWritePhase::WritableQuiescent
        );

        // Strict ReadOnly policy never unlocks direct writes.
        assert_eq!(
            navigator_write_phase(NavigatorWritePolicy::ReadOnly, Some(&all_landed), 0),
            NavigatorWritePhase::ReadOnlyDelegated
        );
        assert_eq!(
            navigator_write_phase(NavigatorWritePolicy::ReadOnly, Some(&completed_empty), 0),
            NavigatorWritePhase::ReadOnlyDelegated
        );
    }

    #[test]
    fn store_concurrent_writes_stay_consistent_and_corrupt_file_recovers() {
        let dir = std::env::temp_dir().join(format!("cielon-nav-atomic-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "{ not valid json").unwrap();

        let store = NavigatorStore::open(&dir);
        assert_eq!(store.settings(), NavigatorSettings::default());

        let handles: Vec<_> = (1..=8u32)
            .map(|i| {
                let s = store.clone();
                std::thread::spawn(move || {
                    for j in 0..5u32 {
                        let next = NavigatorSettings {
                            max_concurrent_workers: ((i + j) % 12) + 1,
                            max_retries_per_task: (i % 10) + 1,
                            ..Default::default()
                        };
                        s.set_settings(next).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let in_mem = store.settings();
        let reloaded = NavigatorStore::open(&dir).settings();
        assert_eq!(in_mem, reloaded);

        let leftover_tmps: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmps.is_empty(), "leftover tmp files: {leftover_tmps:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guardrails_honor_settings_retry_limit_when_task_max_attempts_is_zero() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-retry-{}", uuid::Uuid::new_v4())),
        );
        for limit in [1u32, 3u32] {
            let cfg = store.effective(Some(&NavigatorConfig {
                max_retries_per_task: Some(limit),
                ..Default::default()
            }));
            for attempt_idx in 0..limit {
                let board = MissionBoard {
                    mission_id: "m1".into(),
                    tasks: vec![MissionTask {
                        id: "t1".into(),
                        title: "Work".into(),
                        attempts: attempt_idx,
                        ..Default::default() // max_attempts == 0 -> inherits cfg.max_retries_per_task
                    }],
                    ..Default::default()
                };
                assert!(
                    check_dispatch_guardrails(&cfg, Some(&board), 0, 0, 0.0, Some("t1")).is_ok(),
                    "attempt {} of {limit} should be allowed",
                    attempt_idx + 1
                );
            }
            let at_limit = MissionBoard {
                mission_id: "m1".into(),
                tasks: vec![MissionTask {
                    id: "t1".into(),
                    title: "Work".into(),
                    attempts: limit,
                    ..Default::default()
                }],
                ..Default::default()
            };
            assert_eq!(
                check_dispatch_guardrails(&cfg, Some(&at_limit), 0, 0, 0.0, Some("t1")),
                Err(MissionPauseReason::RetryLimit {
                    task_id: "t1".into(),
                    attempts: limit,
                })
            );
        }
    }

    #[test]
    fn instructions_honor_cross_harness_review_flag() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-xhr-{}", uuid::Uuid::new_v4())),
        );
        let mut cfg = store.effective(Some(&NavigatorConfig {
            require_reviewer: Some(true),
            ..Default::default()
        }));
        cfg.crew_preset.cross_harness_review = true;
        let with_cross = format_navigator_instructions(
            &cfg,
            None,
            &[],
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        assert!(with_cross.contains("CROSS-HARNESS"));
        assert!(with_cross.contains("different harness than the implementer"));
        assert!(with_cross.contains("CrossHarnessReview=true"));

        cfg.crew_preset.cross_harness_review = false;
        let without_cross = format_navigator_instructions(
            &cfg,
            None,
            &[],
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        assert!(!without_cross.contains("CROSS-HARNESS"));
        assert!(without_cross.contains("same or different harness"));
        assert!(without_cross.contains("CrossHarnessReview=false"));
    }

    #[test]
    fn registration_lock_is_shared_per_root_and_board_timestamps_are_monotonic() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-lock-{}", uuid::Uuid::new_v4())),
        );
        let a1 = store.registration_lock("root-a");
        let a2 = store.registration_lock("root-a");
        let b1 = store.registration_lock("root-b");
        assert!(Arc::ptr_eq(&a1, &a2));
        assert!(!Arc::ptr_eq(&a1, &b1));

        let future = Utc::now() + chrono::Duration::seconds(60);
        let next = next_board_timestamp(Some(future));
        assert!(next > future);
        let next2 = next_board_timestamp(Some(next));
        assert!(next2 > next);
    }

    #[test]
    fn steer_fallback_accounting_enforces_retry_limit_and_counts_new_turns() {
        let mut board = MissionBoard {
            mission_id: "m-steer-fb".into(),
            tasks: vec![MissionTask {
                id: "t1".into(),
                title: "Implement".into(),
                worker_chat_id: Some("w1".into()),
                reviewer_chat_id: Some("r1".into()),
                attempts: 1,
                max_attempts: 2,
                ..Default::default()
            }],
            ..Default::default()
        };

        // Unrelated chat does nothing.
        assert_eq!(apply_steer_fallback_accounting(&mut board, "other", 3), Ok(false));

        // Reviewer fallback updates status to Reviewing without incrementing worker attempts.
        assert_eq!(apply_steer_fallback_accounting(&mut board, "r1", 3), Ok(true));
        assert_eq!(board.task("t1").unwrap().status, MissionTaskStatus::Reviewing);
        assert_eq!(board.task("t1").unwrap().attempts, 1);

        // First worker steer fallback (1 -> 2) is under max_attempts=2, increments attempts.
        assert_eq!(apply_steer_fallback_accounting(&mut board, "w1", 3), Ok(true));
        assert_eq!(board.task("t1").unwrap().attempts, 2);
        assert_eq!(board.task("t1").unwrap().status, MissionTaskStatus::Running);
        assert_eq!(board.status, MissionStatus::Active);

        // Second worker steer fallback (2 >= 2) trips RetryLimit and pauses the board!
        let err = apply_steer_fallback_accounting(&mut board, "w1", 3).unwrap_err();
        assert_eq!(
            err,
            MissionPauseReason::RetryLimit {
                task_id: "t1".into(),
                attempts: 2,
            }
        );
        assert_eq!(board.status, MissionStatus::PausedGuardrail);
        assert_eq!(board.pause_reason, Some(err));
        assert_eq!(board.task("t1").unwrap().attempts, 2);
    }
}
