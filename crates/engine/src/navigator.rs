//! Cielon Navigator: profile-scoped Fleet Presets, guardrail enforcement,
//! system-instruction formatting, anomaly detection, and Mission Board events.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use cielon_proto::{
    AccessMode, AnomalyKind, Chat, CrewHarnessEligibility, CrewPreset, HarnessId, LandMode,
    MissionBoard, MissionPauseReason, MissionStatus, MissionTaskStatus, NavigatorConfig,
    NavigatorSettings, NavigatorWritePolicy, WorkerAccessPolicy, normalize_navigator_name,
};

use crate::EngineError;

const FILE_NAME: &str = "navigator-settings.json";
const MAX_STORED_PRESETS: usize = 64;
const PENDING_RETRY_STALE_SECS: i64 = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingRetryReservation {
    delegation_task_id: String,
    board_owner_id: String,
    task_id: String,
    child_chat_id: String,
    created_at: chrono::DateTime<Utc>,
}

/// Evaluates whether a harness is genuinely connected for Fleet routing,
/// prompt advertisement, and cross-harness review enforcement. Account-backed
/// harnesses MUST have an active discovered account, and if account discovery
/// fails or is unavailable (`accounts = None`), account-backed harnesses are
/// conservatively marked `false`.
pub fn evaluate_crew_harness_connected(
    harness: HarnessId,
    installed: bool,
    enabled: bool,
    accounts: Option<&cielon_proto::AgentAccountsSnapshot>,
) -> bool {
    if harness == HarnessId::Mock || !installed || !enabled {
        return false;
    }
    match accounts {
        Some(snapshot) => {
            if harness.uses_agent_accounts() {
                snapshot
                    .accounts
                    .iter()
                    .any(|a| a.harness == harness && a.active)
            } else {
                let has_any = snapshot.accounts.iter().any(|a| a.harness == harness);
                !has_any
                    || snapshot
                        .accounts
                        .iter()
                        .any(|a| a.harness == harness && a.active)
            }
        }
        None => !harness.uses_agent_accounts(),
    }
}

/// Builds Fleet harness statuses for `<navigator-role>` prompt injection using
/// the same account-backed connectivity evaluation as `ListCrew`.
pub fn build_prompt_crew_harnesses(
    descriptors: &[crate::registry::HarnessDescriptor],
    accounts: Option<&cielon_proto::AgentAccountsSnapshot>,
) -> Vec<CrewHarnessStatus> {
    let mut out = Vec::with_capacity(descriptors.len());
    for info in descriptors {
        let enabled = info.enabled.unwrap_or(info.installed) && info.id != HarnessId::Mock;
        let connected =
            evaluate_crew_harness_connected(info.id, info.installed, enabled, accounts);
        let mut max_used: Option<(f32, String)> = None;
        if let Some(snapshot) = accounts {
            for acc in snapshot
                .accounts
                .iter()
                .filter(|a| a.harness == info.id && a.active)
            {
                for w in &acc.usage_windows {
                    if max_used.as_ref().is_none_or(|(u, _)| w.used_fraction > *u) {
                        max_used = Some((w.used_fraction, w.label.clone()));
                    }
                }
            }
        }
        let (headroom, headroom_note) = match max_used {
            Some((u, label)) if u >= 0.95 => (
                HeadroomTier::Exhausted,
                Some(format!("{label}: {:.0}% used", u * 100.0)),
            ),
            Some((u, label)) if u >= 0.80 => (
                HeadroomTier::Low,
                Some(format!("{label}: {:.0}% used", u * 100.0)),
            ),
            Some((u, label)) => (
                HeadroomTier::Healthy,
                Some(format!("{label}: {:.0}% used", u * 100.0)),
            ),
            None => (HeadroomTier::Unknown, None),
        };
        out.push(CrewHarnessStatus {
            harness: info.id,
            display_name: info.name.clone(),
            installed: info.installed,
            enabled,
            connected,
            headroom,
            headroom_note,
            models: Vec::new(),
        });
    }
    out
}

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
    pub name: Option<String>,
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
    pending_retries: Mutex<Vec<PendingRetryReservation>>,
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
                pending_retries: Mutex::new(Vec::new()),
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

    /// Reserves a pending retry slot atomically under `registration_lock` for a
    /// non-steer worker attempt whose `task.attempts` increment has not yet been
    /// persisted to the Mission Board.
    pub fn reserve_pending_retry(
        &self,
        delegation_task_id: &str,
        board_owner_id: &str,
        task_id: &str,
        child_chat_id: &str,
    ) {
        let mut pending = lock(&self.inner.pending_retries);
        if pending
            .iter()
            .any(|r| r.delegation_task_id == delegation_task_id)
        {
            return;
        }
        pending.push(PendingRetryReservation {
            delegation_task_id: delegation_task_id.to_owned(),
            board_owner_id: board_owner_id.to_owned(),
            task_id: task_id.to_owned(),
            child_chat_id: child_chat_id.to_owned(),
            created_at: Utc::now(),
        });
    }

    /// Counts currently reserved (uncommitted) retry attempts for `(board_owner_id, task_id)`,
    /// pruning reservations that have expired past the safety TTL while no longer open.
    pub fn pending_retry_count(
        &self,
        board_owner_id: &str,
        task_id: &str,
        open_delegation_ids: Option<&HashSet<String>>,
    ) -> u32 {
        let now = Utc::now();
        let mut pending = lock(&self.inner.pending_retries);
        if let Some(open_ids) = open_delegation_ids {
            pending.retain(|r| {
                open_ids.contains(&r.delegation_task_id)
                    || now.signed_duration_since(r.created_at).num_seconds()
                        < PENDING_RETRY_STALE_SECS
            });
        }
        pending
            .iter()
            .filter(|r| r.board_owner_id == board_owner_id && r.task_id == task_id)
            .count() as u32
    }

    /// Releases a pending retry reservation when its delegation is discarded or cancelled.
    pub fn release_pending_retry_by_delegation(&self, delegation_task_id: &str) -> bool {
        let mut pending = lock(&self.inner.pending_retries);
        let before = pending.len();
        pending.retain(|r| r.delegation_task_id != delegation_task_id);
        pending.len() != before
    }

    /// Releases up to `count` oldest pending retry reservations for `(board_owner_id, task_id)`
    /// once `task.attempts` has been durably incremented on the Mission Board.
    pub fn release_pending_retries_for_task(
        &self,
        board_owner_id: &str,
        task_id: &str,
        mut count: usize,
    ) -> usize {
        if count == 0 {
            return 0;
        }
        let mut pending = lock(&self.inner.pending_retries);
        let mut released = 0;
        pending.retain(|r| {
            if count > 0 && r.board_owner_id == board_owner_id && r.task_id == task_id {
                count -= 1;
                released += 1;
                false
            } else {
                true
            }
        });
        released
    }

    /// Clears all pending retry reservations for a task (e.g. when removed or terminal).
    pub fn clear_pending_retries_for_task(&self, board_owner_id: &str, task_id: &str) {
        let mut pending = lock(&self.inner.pending_retries);
        pending.retain(|r| !(r.board_owner_id == board_owner_id && r.task_id == task_id));
    }

    pub fn effective(&self, chat_nav: Option<&NavigatorConfig>) -> EffectiveNavigatorConfig {
        let global = self.settings();
        let name = normalize_navigator_name(chat_nav.and_then(|c| c.name.as_deref()));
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
            name,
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
            "Fleet {} disallows {}. Choose an allowed harness.",
            preset.name,
            harness.as_str()
        ));
    }
    if !preset.is_known_role(role) {
        return Err(format!(
            "Unknown role '{role}' in fleet {}. Use a built-in role or declare the custom role in the active fleet preset.",
            preset.name
        ));
    }
    if let Some(spec) = preset.role_spec(role) {
        if !spec.enabled {
            return Err(format!("Role {role} is disabled in fleet {}.", preset.name));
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
    check_dispatch_guardrails_with_pending(
        cfg,
        board,
        active_workers,
        caller_depth,
        spent_usd,
        task_id,
        0,
    )
}

/// Deterministic engine guardrail check before launching a new worker task,
/// accounting for in-flight reserved retry attempts (`pending_task_attempts`)
/// that have passed registration under `registration_lock` but not yet committed
/// their `task.attempts` increment on the Mission Board.
pub fn check_dispatch_guardrails_with_pending(
    cfg: &EffectiveNavigatorConfig,
    board: Option<&MissionBoard>,
    active_workers: u32,
    caller_depth: u8,
    spent_usd: f64,
    task_id: Option<&str>,
    pending_task_attempts: u32,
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
        let effective_attempts = task.attempts.saturating_add(pending_task_attempts);
        if effective_attempts >= limit {
            return Err(MissionPauseReason::RetryLimit {
                task_id: tid.to_string(),
                attempts: effective_attempts,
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
/// that warrants automatic Fleet failover.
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
            "Provider rate limit or quota hit; consider failing over this task (reusing its worktree) to the next healthy harness in your Fleet.".to_string(),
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

fn describe_target(t: &cielon_proto::AgentTarget) -> String {
    use cielon_proto::ExecutionTarget;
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
                "EXECUTION BOUNDARY (QUIESCENT — DIRECT WRITE UNLOCKED): All mission tasks are landed on the target branch with zero active workers. Direct writes on this checkout (bounded by this chat's Access pill) are ONLY for quick final verification builds/tests, git commit/push, or tiny 1-file touch-ups. Any new feature, redesign, or multi-file follow-up request from the user MUST start a new `mission_plan` wave and delegate in parallel via `create_chats` (read-only protection automatically re-engages while workers run) — NEVER implement whole features solo in the Navigator thread.\n",
            );
        }
        (NavigatorWritePolicy::WhenQuiescent, NavigatorWritePhase::ReadOnlyDelegated) => {
            out.push_str(
                "EXECUTION BOUNDARY (DELEGATING — READ-ONLY): You are READ-ONLY while planning or while worker tasks/unlanded branches are active. Read files, search code, and inspect git status/diffs locally to plan and verify accurately, and delegate code edits and mutating test/build work to Fleet workers via `create_chats` / `create_chat`. Once all mission tasks are landed on the target branch with zero active workers, direct write access unlocks automatically on your next turn for quick final verification or git commit/push.\n",
            );
        }
        (NavigatorWritePolicy::ReadOnly, NavigatorWritePhase::ReadOnlyDelegated) => {
            out.push_str(
                "EXECUTION BOUNDARY: You are strictly READ-ONLY. You may read files, search code, and inspect git status/diffs locally to plan and verify accurately, but NEVER edit source files or run mutating commands directly. Delegate all code edits and mutating test/build work to Fleet workers via `create_chats` / `create_chat`.\n",
            );
        }
    }
    out.push_str("OPERATING CADENCE:\n");
    out.push_str(
        "1. PARALLEL-FIRST DECOMPOSITION & DISPATCH: Act autonomously from message 1. Inspect only what you need, split non-trivial work upfront into disjoint parallel tasks (targeting up to `MaxConcurrent` active workers), record them via `mission_plan`, and dispatch the entire independent wave in ONE `create_chats` call — never 1-by-1 with sequential `create_chat` calls. Excess tasks in `create_chats` queue automatically in the engine and launch as slots free up. Use `isolation: \"auto\"` (2+ concurrent writers automatically receive isolated managed worktrees; read-only scouts/reviewers share the checkout).\n",
    );
    out.push_str(
        "2. PIPELINE WITH `wake: \"each\"`: Default to `wake: \"each\"` on independent tasks so finished workers can be verified, reviewed, or landed immediately — freeing slots and advancing downstream work instead of sitting idle behind the slowest straggler. Reserve `wake: \"all\"` strictly for all-or-nothing synthesis steps. After dispatching, end your turn to sleep at zero idle token burn; Cielon wakes you on completions, worker questions, stalls, or provider rate limits.\n",
    );
    out.push_str(
        "3. CIELON DELEGATION ONLY (NO NATIVE SUBAGENT BYPASS): Always delegate coding, research, and review work through Cielon `create_chats` / `create_chat` so tasks appear on the Mission Board and run in managed worktrees. NEVER use harness-native subagent tools (`invoke_subagent`, `define_subagent`, `run_workflow`, `swarm`, `Agent`/`Task`) for mission tasks (only harness-exclusive utilities with no Cielon equivalent, such as image generation, may run natively).\n",
    );
    if cfg.require_reviewer {
        if cfg.crew_preset.cross_harness_review {
            out.push_str(
                "4. PRE-LAND REVIEW GATE (REQUIRED, CROSS-HARNESS) & WARM REUSE: Before calling `mission_land` on any code-modifying task, dispatch an independent read-only Reviewer worker on a different harness than the implementer (`reuse_worktree_of`) to audit the worker's unlanded worktree/branch at its exact HEAD commit and record its verdict via `mission_update`. On rejection, send fixes to the same warm worker and worktree via `send_message` (avoid cold respawns and redundant rebuilds).\n",
            );
        } else {
            out.push_str(
                "4. PRE-LAND REVIEW GATE (REQUIRED) & WARM REUSE: Before calling `mission_land` on any code-modifying task, dispatch an independent read-only Reviewer worker (same or different harness, `reuse_worktree_of`) to audit the worker's unlanded worktree/branch at its exact HEAD commit and record its verdict via `mission_update`. On rejection, send fixes to the same warm worker and worktree via `send_message` (avoid cold respawns and redundant rebuilds).\n",
            );
        }
    } else {
        out.push_str(
            "4. VERIFICATION, OPTIONAL REVIEW & WARM REUSE: Inspect actual diffs and worker test results yourself before calling `mission_land` rather than running serial Reviewer waves on every small wave; reserve optional Reviewers for high-risk or cross-cutting changes. Whenever you do run a Reviewer pass, review the worker's unlanded worktree/branch (`reuse_worktree_of`) BEFORE calling `mission_land` so any fixes reuse the same warm worker and worktree via `send_message` (avoiding cold respawns and redundant rebuilds).\n",
        );
    }
    out.push_str(
        "5. LANDING: Call `mission_land` to merge verified worker branches cleanly into the target checkout (clean landed worktrees hibernate automatically with recovery refs). If `mission_land` reports conflicts, spawn a focused Integrator worker to resolve them and re-verify.\n",
    );
    out.push_str(
        "6. ESCALATIONS: Answer technical/spec worker questions via `respond_to_input`. Escalate genuine product ambiguity to the user. NEVER try to approve tool/command permissions — those always surface directly to the user.\n",
    );
    out.push_str(
        "7. USER FLEET ROLE DIRECTIVES: When the user mentions a Fleet role (`@<role>`, `zeron-role:<role>`, or `[User Fleet directive: ...]`), you MUST honor that exact role slug directly when planning (`mission_plan`) and dispatching via `create_chat`/`create_chats` (`role: \"<role>\"`); when a message is routed from a subagent (`[From subagent ...]`), consider reusing that subagent's branch/worktree context if applicable.\n",
    );
    out.push_str(&format!(
        "GUARDRAILS: Fleet={} | WorkerAccess={} | ReviewerRequired={} | CrossHarnessReview={} | MaxConcurrent={} | MaxRetries={} | MaxDepth={} | LandMode={:?}",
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
    if let Some(name) = cfg.name.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!(" | Name={name}"));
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
        out.push_str("CONNECTED FLEET HARNESSES:\n");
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
        out.push_str("FLEET ROLES:\n");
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
    apply_steer_fallback_accounting_with_pending(board, child_chat_id, max_retries_per_task, |_| 0)
}

/// Same as `apply_steer_fallback_accounting`, additionally accounting for any
/// pending uncommitted retry reservations for the bound task.
pub fn apply_steer_fallback_accounting_with_pending(
    board: &mut MissionBoard,
    child_chat_id: &str,
    max_retries_per_task: u32,
    pending_for_task: impl FnOnce(&str) -> u32,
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
        board.tasks[task_idx].status = cielon_proto::MissionTaskStatus::Reviewing;
        board.tasks[task_idx].updated_at = now;
        board.updated_at = next_board_timestamp(Some(board.updated_at));
        return Ok(true);
    }
    let max_attempts = if board.tasks[task_idx].max_attempts > 0 {
        board.tasks[task_idx].max_attempts
    } else {
        max_retries_per_task
    };
    let effective_attempts = board.tasks[task_idx]
        .attempts
        .saturating_add(pending_for_task(&board.tasks[task_idx].id));
    if effective_attempts >= max_attempts {
        let reason = MissionPauseReason::RetryLimit {
            task_id: board.tasks[task_idx].id.clone(),
            attempts: effective_attempts,
        };
        apply_guardrail_pause(board, reason.clone());
        return Err(reason);
    }
    board.tasks[task_idx].attempts = board.tasks[task_idx].attempts.saturating_add(1);
    board.tasks[task_idx].status = cielon_proto::MissionTaskStatus::Running;
    board.tasks[task_idx].worktree_hibernated = false;
    board.tasks[task_idx].updated_at = now;
    board.updated_at = next_board_timestamp(Some(board.updated_at));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cielon_proto::{ChatKind, MissionTask, MissionTaskStatus};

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
        assert!(check(HarnessId::Mock, "tester", 0).unwrap_err().contains("Fleet Test disallows mock"));
        assert!(check(HarnessId::Codex, "scout", 0).unwrap_err().contains("disabled in fleet Test"));
        assert!(check(HarnessId::Codex, "unknown-role", 0).unwrap_err().contains("fleet preset"));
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
            "GUARDRAILS: Fleet=Test",
            "HARNESS POLICY",
            "CONNECTED FLEET HARNESSES:",
            "FLEET ROLES:",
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
                let mut u = cielon_proto::ChatUsage::default();
                u.models.insert(
                    "mock".into(),
                    cielon_proto::ApiUsage {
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

    #[test]
    fn pending_retry_reservation_prevents_concurrent_last_slot_bypass_and_releases_cleanly() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-retry-res-{}", uuid::Uuid::new_v4())),
        );
        let cfg = store.effective(None);
        let mut board = MissionBoard {
            mission_id: "m-retry-res".into(),
            tasks: vec![MissionTask {
                id: "t1".into(),
                title: "Task 1".into(),
                worker_chat_id: Some("w1".into()),
                attempts: 2,
                max_attempts: 3,
                ..Default::default()
            }],
            ..Default::default()
        };

        // First concurrent dispatch checks guardrails with 0 pending -> allowed, reserves slot d1.
        let p0 = store.pending_retry_count("nav-1", "t1", None);
        assert_eq!(p0, 0);
        assert!(
            check_dispatch_guardrails_with_pending(&cfg, Some(&board), 0, 0, 0.0, Some("t1"), p0)
                .is_ok()
        );
        store.reserve_pending_retry("d1", "nav-1", "t1", "w1");

        // Second concurrent dispatch arrives BEFORE MCP increments `task.attempts` on disk:
        // pending=1 makes effective_attempts = 2 + 1 = 3 >= max_attempts (3) -> REJECTED!
        let p1 = store.pending_retry_count("nav-1", "t1", None);
        assert_eq!(p1, 1);
        assert_eq!(
            check_dispatch_guardrails_with_pending(&cfg, Some(&board), 0, 0, 0.0, Some("t1"), p1),
            Err(MissionPauseReason::RetryLimit {
                task_id: "t1".into(),
                attempts: 3,
            })
        );

        // Steer fallback accounting also respects the pending reservation.
        let mut fallback_board = board.clone();
        assert_eq!(
            apply_steer_fallback_accounting_with_pending(&mut fallback_board, "w1", 3, |tid| {
                store.pending_retry_count("nav-1", tid, None)
            }),
            Err(MissionPauseReason::RetryLimit {
                task_id: "t1".into(),
                attempts: 3,
            })
        );

        // If delivery fails and d1 is discarded, the reserved retry slot is released cleanly.
        assert!(store.release_pending_retry_by_delegation("d1"));
        assert_eq!(store.pending_retry_count("nav-1", "t1", None), 0);
        assert!(
            check_dispatch_guardrails_with_pending(&cfg, Some(&board), 0, 0, 0.0, Some("t1"), 0)
                .is_ok()
        );

        // When a dispatch succeeds and MCP increments `task.attempts` (2 -> 3), releasing 1
        // reservation brings pending back to 0 without double-counting.
        store.reserve_pending_retry("d2", "nav-1", "t1", "w1");
        board.task_mut("t1").unwrap().attempts = 3;
        assert_eq!(store.release_pending_retries_for_task("nav-1", "t1", 1), 1);
        assert_eq!(store.pending_retry_count("nav-1", "t1", None), 0);

        // In-place landing (and terminal discard) clears any remaining pending retries for the task.
        store.reserve_pending_retry("d3", "nav-1", "t1", "w1");
        assert_eq!(store.pending_retry_count("nav-1", "t1", None), 1);
        store.clear_pending_retries_for_task("nav-1", "t1");
        assert_eq!(store.pending_retry_count("nav-1", "t1", None), 0);
    }

    #[test]
    fn registration_lock_then_board_lock_serializes_concurrent_register_and_steer_fallback() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-lock-order-{}", uuid::Uuid::new_v4())),
        );
        let cfg = store.effective(None);
        let shared_board = Arc::new(Mutex::new(MissionBoard {
            mission_id: "m-race".into(),
            tasks: vec![MissionTask {
                id: "t1".into(),
                title: "Race task".into(),
                worker_chat_id: Some("w1".into()),
                attempts: 2,
                max_attempts: 3,
                ..Default::default()
            }],
            ..Default::default()
        }));
        let barrier = Arc::new(std::sync::Barrier::new(2));

        // Thread 1 mimics REGISTER_DELEGATED_TASK: registration_lock -> board_lock -> check -> reserve.
        let s1 = store.clone();
        let b1 = shared_board.clone();
        let bar1 = barrier.clone();
        let cfg1 = cfg.clone();
        let t_register = std::thread::spawn(move || {
            bar1.wait();
            let reg_lock = s1.registration_lock("root-nav");
            let _reg_guard = reg_lock.lock().unwrap();
            let board_lock = s1.board_lock("root-nav");
            let _board_guard = board_lock.lock().unwrap();
            let board = b1.lock().unwrap();
            let pending = s1.pending_retry_count("root-nav", "t1", None);
            let allowed = check_dispatch_guardrails_with_pending(
                &cfg1,
                Some(&board),
                0,
                0,
                0.0,
                Some("t1"),
                pending,
            )
            .is_ok();
            if allowed {
                s1.reserve_pending_retry("d-race", "root-nav", "t1", "w1");
            }
            allowed
        });

        // Thread 2 mimics doc_host enforce_and_record_navigator_steer_fallback:
        // registration_lock -> board_lock -> apply_steer_fallback_accounting_with_pending.
        let s2 = store.clone();
        let b2 = shared_board.clone();
        let bar2 = barrier.clone();
        let t_fallback = std::thread::spawn(move || {
            bar2.wait();
            let reg_lock = s2.registration_lock("root-nav");
            let _reg_guard = reg_lock.lock().unwrap();
            let board_lock = s2.board_lock("root-nav");
            let _board_guard = board_lock.lock().unwrap();
            let mut board = b2.lock().unwrap();
            apply_steer_fallback_accounting_with_pending(&mut board, "w1", 3, |tid| {
                s2.pending_retry_count("root-nav", tid, None)
            })
            .is_ok()
        });

        let register_won = t_register.join().unwrap();
        let fallback_won = t_fallback.join().unwrap();
        assert_ne!(
            register_won, fallback_won,
            "exactly one of concurrent register / steer-fallback must claim the final retry slot"
        );
    }

    #[test]
    fn delegation_cancel_and_discard_ownership_gate_pending_retry_release() {
        let dir =
            std::env::temp_dir().join(format!("cielon-del-own-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = NavigatorStore::open(&dir);
        let delegations = crate::delegation::Delegations::open(&dir);
        let registered = delegations
            .register(crate::delegation::NewTask {
                parent_turn_id: "turn-1".into(),
                parent_chat_id: "nav-owner".into(),
                target_device_id: "dev-1".into(),
                message_id: "msg-1".into(),
                harness: HarnessId::Codex,
                model: None,
                title: "Worker".into(),
                mode: cielon_proto::DelegationMode::default(),
                completion_wake: cielon_proto::CompletionWake::Always,
                baseline: cielon_proto::DelegationBaseline::default(),
                child_chat_id: "worker-1".into(),
            })
            .unwrap();
        store.reserve_pending_retry(&registered.task_id, "nav-owner", "t1", "worker-1");

        // Non-owner cancel / discard MUST fail and leave the pending retry reservation intact.
        assert!(delegations.cancel("other-chat", &registered.task_id).is_none());
        assert!(!delegations.discard("other-chat", &registered.task_id));
        assert_eq!(store.pending_retry_count("nav-owner", "t1", None), 1);

        // Owner cancel succeeds and allows releasing the pending retry reservation.
        assert!(delegations.cancel("nav-owner", &registered.task_id).is_some());
        assert!(store.release_pending_retry_by_delegation(&registered.task_id));
        assert_eq!(store.pending_retry_count("nav-owner", "t1", None), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_prompt_crew_harnesses_uses_active_accounts_and_fails_closed_when_unavailable() {
        let make_desc = |id: HarnessId, name: &str| crate::registry::HarnessDescriptor {
            id,
            name: name.into(),
            supports_steering: true,
            steering_mode: cielon_proto::SteeringMode::StepBoundary,
            reasoning_levels: Vec::new(),
            installed: true,
            can_install: false,
            enabled: Some(true),
            access_modes: Vec::new(),
            supports_plan: false,
            icon: None,
            probe_inconclusive: false,
            probe_retry_after_ms: None,
        };
        let descriptors = vec![
            make_desc(HarnessId::Codex, "Codex"),
            make_desc(HarnessId::ClaudeCode, "Claude Code"),
            make_desc(HarnessId::Fx, "Fx"),
        ];

        // With accounts unavailable (`None`), account-backed harnesses MUST NOT be advertised as connected.
        let offline = build_prompt_crew_harnesses(&descriptors, None);
        assert!(
            !offline
                .iter()
                .find(|h| h.harness == HarnessId::Codex)
                .unwrap()
                .connected
        );
        assert!(
            !offline
                .iter()
                .find(|h| h.harness == HarnessId::ClaudeCode)
                .unwrap()
                .connected
        );
        assert!(
            offline
                .iter()
                .find(|h| h.harness == HarnessId::Fx)
                .unwrap()
                .connected
        );

        // With only Codex having an active account, ClaudeCode stays disconnected and is omitted
        // from `<navigator-role>`'s CONNECTED FLEET HARNESSES list.
        let snap = cielon_proto::AgentAccountsSnapshot {
            accounts: vec![cielon_proto::AgentAccount {
                id: "acc-codex".into(),
                harness: HarnessId::Codex,
                email: Some("dev@example.com".into()),
                plan_label: None,
                active: true,
                usage_windows: Vec::new(),
                codex_reset_credits: None,
                usage_fetched_at: None,
                usage_error: None,
                display_name: None,
                organization: None,
                auth_kind: None,
                switchable: true,
                saved_at: None,
                provider: None,
            }],
            warnings: Vec::new(),
        };
        let online = build_prompt_crew_harnesses(&descriptors, Some(&snap));
        assert!(
            online
                .iter()
                .find(|h| h.harness == HarnessId::Codex)
                .unwrap()
                .connected
        );
        assert!(
            !online
                .iter()
                .find(|h| h.harness == HarnessId::ClaudeCode)
                .unwrap()
                .connected
        );

        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-prompt-conn-{}", uuid::Uuid::new_v4())),
        );
        let cfg = store.effective(None);
        let rendered = format_navigator_instructions(
            &cfg,
            None,
            &online,
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        assert!(rendered.contains("- codex (connected"));
        assert!(!rendered.contains("- claude-code ("));
    }

    #[test]
    fn instructions_enforce_parallel_first_pipelining_and_block_native_subagents() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-parallel-{}", uuid::Uuid::new_v4())),
        );
        let cfg = store.effective(Some(&NavigatorConfig {
            require_reviewer: Some(false),
            max_concurrent_workers: Some(4),
            ..Default::default()
        }));

        let prompt = format_navigator_instructions(
            &cfg,
            None,
            &[],
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        for expected in [
            "DELEGATING — READ-ONLY",
            "MaxConcurrent",
            "ONE `create_chats` call",
            "never 1-by-1 with sequential `create_chat` calls",
            "queue automatically in the engine",
            "Default to `wake: \"each\"`",
            "Reserve `wake: \"all\"` strictly for all-or-nothing synthesis",
            "NEVER use harness-native subagent tools",
            "`invoke_subagent`, `define_subagent`, `run_workflow`, `swarm`, `Agent`/`Task`",
            "Inspect actual diffs and worker test results yourself",
            "rather than running serial Reviewer waves on every small wave",
            "high-risk or cross-cutting changes",
            "unlanded worktree/branch (`reuse_worktree_of`) BEFORE calling `mission_land`",
            "warm worker and worktree via `send_message`",
        ] {
            assert!(prompt.contains(expected), "missing `{expected}` in:\n{prompt}");
        }
        assert!(!prompt.contains("CROSS-HARNESS"));
    }

    #[test]
    fn instructions_pre_land_review_and_warm_reuse_when_reviewer_required() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-preland-{}", uuid::Uuid::new_v4())),
        );
        let mut cfg = store.effective(Some(&NavigatorConfig {
            require_reviewer: Some(true),
            write_policy: Some(NavigatorWritePolicy::ReadOnly),
            ..Default::default()
        }));

        for cross_harness in [true, false] {
            cfg.crew_preset.cross_harness_review = cross_harness;
            let prompt = format_navigator_instructions(
                &cfg,
                None,
                &[],
                NavigatorWritePhase::ReadOnlyDelegated,
            );
            assert!(prompt.contains("strictly READ-ONLY"));
            assert!(prompt.contains("PRE-LAND REVIEW GATE"));
            assert!(prompt.contains("Before calling `mission_land`"));
            assert!(prompt.contains("`reuse_worktree_of`"));
            assert!(prompt.contains("unlanded worktree/branch at its exact HEAD commit"));
            assert!(prompt.contains("same warm worker and worktree via `send_message`"));
            assert!(prompt.contains("avoid cold respawns and redundant rebuilds"));
            assert!(prompt.contains("Default to `wake: \"each\"`"));
            assert!(prompt.contains("NEVER use harness-native subagent tools"));
            assert!(!prompt.contains("rather than running serial Reviewer waves"));
            if cross_harness {
                assert!(prompt.contains("CROSS-HARNESS"));
                assert!(prompt.contains("different harness than the implementer"));
            } else {
                assert!(!prompt.contains("CROSS-HARNESS"));
                assert!(prompt.contains("same or different harness"));
            }
        }
    }

    #[test]
    fn instructions_quiescent_write_phase_prevents_solo_coder_drift() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-quiescent-{}", uuid::Uuid::new_v4())),
        );
        let cfg = store.effective(Some(&NavigatorConfig {
            require_reviewer: Some(false),
            write_policy: Some(NavigatorWritePolicy::WhenQuiescent),
            ..Default::default()
        }));

        let quiescent = format_navigator_instructions(
            &cfg,
            None,
            &[],
            NavigatorWritePhase::WritableQuiescent,
        );
        for expected in [
            "QUIESCENT — DIRECT WRITE UNLOCKED",
            "ONLY for quick final verification builds/tests, git commit/push, or tiny 1-file touch-ups",
            "Any new feature, redesign, or multi-file follow-up request from the user MUST start a new `mission_plan` wave and delegate in parallel via `create_chats`",
            "NEVER implement whole features solo in the Navigator thread",
            "Default to `wake: \"each\"`",
            "NEVER use harness-native subagent tools",
            "USER FLEET ROLE DIRECTIVES",
            "zeron-role:<role>",
            "[From subagent ...]",
        ] {
            assert!(
                quiescent.contains(expected),
                "missing `{expected}` in:\n{quiescent}"
            );
        }
        assert!(!quiescent.contains("DELEGATING — READ-ONLY"));
    }

    #[test]
    fn effective_config_normalizes_name_and_instructions_include_it_when_present() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nav-name-{}", uuid::Uuid::new_v4())),
        );

        let unnamed = store.effective(Some(&NavigatorConfig {
            name: Some("   \n\t  ".into()),
            ..Default::default()
        }));
        assert_eq!(unnamed.name, None);
        let unnamed_prompt = format_navigator_instructions(
            &unnamed,
            None,
            &[],
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        assert!(!unnamed_prompt.contains("Name="));

        let named = store.effective(Some(&NavigatorConfig {
            name: Some("  Captain\n  Nova  ".into()),
            ..Default::default()
        }));
        assert_eq!(named.name.as_deref(), Some("Captain Nova"));
        let named_prompt = format_navigator_instructions(
            &named,
            None,
            &[],
            NavigatorWritePhase::ReadOnlyDelegated,
        );
        let guardrails_line = named_prompt
            .lines()
            .find(|line| line.starts_with("GUARDRAILS:"))
            .expect("GUARDRAILS line");
        assert!(
            guardrails_line.contains("Name=Captain Nova"),
            "expected Name=Captain Nova in `{guardrails_line}`"
        );
    }
}
