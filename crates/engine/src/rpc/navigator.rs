//! Engine RPC handlers for Cielon Navigator:
//! - Settings & Fleet Presets (`GetNavigatorSettings`, `SetNavigatorSettings`, `ListCrew`)
//! - Mission Board (`GetMissionBoard`, `WatchMissionBoard`, `UpsertMissionBoard`)
//! - Landing, Discard & Restore (`LandMissionTask`, `DiscardMissionTask`, `RestoreMissionWorktree`, `ExportGitBundle`)
//! - Guardrail Pause Recovery (`ContinueNavigator`)

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use zeron_proto::{
    AccessMode, Chat, ChatConfig, ChatKind, CrewHarnessEligibility, CrewPreset, HarnessId,
    MissionBoard, MissionPauseReason, MissionRole, MissionStatus, MissionTask, MissionTaskStatus,
    NavigatorConfig, NavigatorSettings, ReviewVerdict, SandboxLevel, TaskIsolation,
};
use zeron_rpc::{RpcError, RpcReply, methods, parse_params};

use super::EngineRpc;
use crate::navigator::{
    CrewHarnessDetails, CrewHarnessStatus, CrewModelInfo, CrewSnapshot, EffectiveNavigatorConfig,
    HeadroomTier, NavigatorStore, NavigatorWritePhase, apply_guardrail_pause, chat_depth,
    check_dispatch_guardrails_with_pending, evaluate_crew_harness_connected,
    navigator_tree_chat_ids, navigator_write_phase, next_board_timestamp, root_navigator_chat,
    tree_spent_usd,
};
use crate::repos::LandOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RegisteredBinding {
    task_id: String,
    role: MissionRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RegisterGuardrailOutcome {
    pub(super) steered_active_turn: bool,
    pub(super) queued_for_slot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GitToplevel {
    Found(PathBuf),
    NotARepo,
    Indeterminate,
}

fn git_worktree_toplevel(dir: &Path) -> GitToplevel {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "rev-parse",
            "--show-toplevel",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    crate::repos::hide_console_window(&mut cmd);
    let Ok(output) = cmd.output() else {
        return GitToplevel::Indeterminate;
    };
    if output.status.success() {
        let Ok(raw) = String::from_utf8(output.stdout) else {
            return GitToplevel::Indeterminate;
        };
        let trimmed = raw.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            return GitToplevel::Indeterminate;
        }
        return match Path::new(trimmed).canonicalize() {
            Ok(canon) => GitToplevel::Found(canon),
            Err(_) => GitToplevel::Indeterminate,
        };
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if stderr.contains("not a git repository") {
        GitToplevel::NotARepo
    } else {
        GitToplevel::Indeterminate
    }
}

/// Defensive overlap check for hibernation/reclaim guards ONLY: returns true when
/// two paths share a checkout (exact, canonical containment, shared managed worktree
/// storage ID, or overlapping Git worktree top-levels), OR when checkout identity
/// cannot be established (fail CLOSED).
fn checkout_overlaps_for_protection(
    a: &Path,
    b: &Path,
    storage: Option<&crate::worktree_storage::Storage>,
) -> bool {
    if a == b {
        return true;
    }
    let (Ok(ca), Ok(cb)) = (a.canonicalize(), b.canonicalize()) else {
        return true;
    };
    if ca == cb || ca.starts_with(&cb) || cb.starts_with(&ca) {
        return true;
    }
    if let Some(storage) = storage {
        match (storage.managed_id_for(&ca), storage.managed_id_for(&cb)) {
            (Ok(Some(id_a)), Ok(Some(id_b))) if id_a == id_b => return true,
            (Err(_), _) | (_, Err(_)) => return true,
            _ => {}
        }
    }
    match (git_worktree_toplevel(&ca), git_worktree_toplevel(&cb)) {
        (GitToplevel::Found(ta), GitToplevel::Found(tb)) => {
            ta == tb || ta.starts_with(&tb) || tb.starts_with(&ta)
        }
        (GitToplevel::Indeterminate, _) | (_, GitToplevel::Indeterminate) => true,
        (GitToplevel::Found(ta), GitToplevel::NotARepo) => {
            ta.starts_with(&cb) || cb.starts_with(&ta)
        }
        (GitToplevel::NotARepo, GitToplevel::Found(tb)) => {
            ca.starts_with(&tb) || tb.starts_with(&ca)
        }
        (GitToplevel::NotARepo, GitToplevel::NotARepo) => false,
    }
}

/// Exact Git checkout identity check for in-place landing in `land_mission_task`:
/// returns true ONLY when both paths exist and resolve to the exact same Git worktree
/// top-level (`git_worktree_toplevel(a) == git_worktree_toplevel(b)`, canonicalized),
/// or exact canonical path equality when neither path is inside a Git repository.
/// A nested Git worktree (e.g. `/repo/.worktrees/wt1` inside `/repo`) has its own
/// top-level and returns `false` so its branch is merged rather than landed in-place.
fn same_git_checkout(a: &Path, b: &Path) -> bool {
    let (Ok(ca), Ok(cb)) = (a.canonicalize(), b.canonicalize()) else {
        return false;
    };
    match (git_worktree_toplevel(&ca), git_worktree_toplevel(&cb)) {
        (GitToplevel::Found(ta), GitToplevel::Found(tb)) => ta == tb,
        (GitToplevel::NotARepo, GitToplevel::NotARepo) => ca == cb,
        _ => false,
    }
}

/// Fail-closed guard for hibernation/reclaim: returns true if `candidate` matches
/// or overlaps any Navigator checkout `cwd` (including enclosing checkouts,
/// subdirectories, symlinks, shared Git worktree top-levels, or shared managed
/// worktree storage IDs), OR if any Navigator `cwd` is missing/blank or checkout
/// identity cannot be established.
fn path_matches_navigator_cwd_with_storage(
    candidate: &Path,
    nav_cwds: &[&str],
    storage: Option<&crate::worktree_storage::Storage>,
) -> bool {
    if nav_cwds.is_empty() || nav_cwds.iter().any(|s| s.trim().is_empty()) {
        return true;
    }
    if candidate.canonicalize().is_err() {
        return true;
    }
    nav_cwds
        .iter()
        .map(|s| s.trim())
        .any(|cwd| checkout_overlaps_for_protection(candidate, Path::new(cwd), storage))
}

/// Collects the protected Navigator `cwd`s for `chat_id` by walking the FULL
/// `parent_chat_id` ancestor chain up to root (with cycle detection) and collecting
/// `cwd` for every Navigator chat along the chain. Returns `None` (fail CLOSED) when
/// `self_cwd` is blank, any referenced ancestor in `parent_chat_id` is missing from
/// `chats`, a cycle is detected, no Navigator ancestor exists, or any Navigator chat
/// along the chain has a missing/blank `cwd`.
fn collect_protected_navigator_cwds<'a>(
    chats: &'a [Chat],
    chat_id: &str,
    self_cwd: Option<&'a str>,
) -> Option<Vec<&'a str>> {
    let mut protected: Vec<&'a str> = Vec::new();
    let mut push_unique = |cwd: &'a str| {
        if !protected.contains(&cwd) {
            protected.push(cwd);
        }
    };
    if let Some(raw) = self_cwd {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        push_unique(trimmed);
    }
    let mut cur = chat_id;
    let mut seen: HashSet<&str> = HashSet::new();
    let mut saw_navigator = false;
    loop {
        if !seen.insert(cur) {
            return None;
        }
        let chat = chats.iter().find(|c| c.id == cur)?;
        if chat.is_navigator() {
            saw_navigator = true;
            let cwd = chat
                .cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            push_unique(cwd);
        }
        match chat.parent_chat_id.as_deref() {
            Some(parent) => cur = parent,
            None => break,
        }
    }
    if !saw_navigator || protected.is_empty() {
        return None;
    }
    Some(protected)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LocalLandingSource {
    InPlace,
    Worktree(String),
}

/// Strictly resolves the local landing source for a Mission Task without silently
/// falling back to `inPlace` when worktree metadata or worker chat lookup is missing.
fn resolve_local_landing_source<F>(
    task: &MissionTask,
    target_cwd: &Path,
    lookup_worker_cwd: F,
) -> Result<LocalLandingSource, RpcError>
where
    F: FnOnce(&str) -> Result<Option<Option<String>>, RpcError>,
{
    let requires_isolated_worktree = task.isolation == TaskIsolation::Worktree
        || task.branch.is_some()
        || task.worktree_id.is_some();

    let resolved_path: Option<String> = match task
        .worktree_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(path) => Some(path.to_owned()),
        None => match task
            .worker_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(cid) => {
                let worker_cwd = lookup_worker_cwd(cid)?.ok_or_else(|| {
                    RpcError::Failed(format!(
                        "Cannot land task '{}': worker chat '{}' was not found",
                        task.id, cid
                    ))
                })?;
                let cwd = worker_cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        RpcError::Failed(format!(
                            "Cannot land task '{}': worker chat '{}' has no recorded cwd",
                            task.id, cid
                        ))
                    })?;
                Some(cwd.to_owned())
            }
            None => None,
        },
    };

    if requires_isolated_worktree {
        let path = resolved_path.ok_or_else(|| {
            RpcError::Failed(format!(
                "Cannot land isolated task '{}': missing worktree path",
                task.id
            ))
        })?;
        let wt_path = Path::new(&path);
        let wt_canon = wt_path.canonicalize().map_err(|e| {
            RpcError::Failed(format!(
                "Cannot land isolated task '{}': failed to canonicalize worktree path '{}': {e}",
                task.id, path
            ))
        })?;
        let target_canon = target_cwd.canonicalize().map_err(|e| {
            RpcError::Failed(format!(
                "Cannot land isolated task '{}': failed to canonicalize Navigator target checkout '{}': {e}",
                task.id,
                target_cwd.display()
            ))
        })?;
        match (
            git_worktree_toplevel(&wt_canon),
            git_worktree_toplevel(&target_canon),
        ) {
            (GitToplevel::Found(ta), GitToplevel::Found(tb)) if ta != tb => {
                return Ok(LocalLandingSource::Worktree(path));
            }
            (GitToplevel::Found(_), GitToplevel::Found(_)) => {
                return Err(RpcError::Failed(format!(
                    "Cannot land isolated task '{}': worktree path '{}' resolves to the Navigator target checkout '{}'",
                    task.id,
                    path,
                    target_cwd.display()
                )));
            }
            (GitToplevel::NotARepo, _) => {
                return Err(RpcError::Failed(format!(
                    "Cannot land isolated task '{}': worktree path '{}' is not a Git repository",
                    task.id, path
                )));
            }
            (_, GitToplevel::NotARepo) => {
                return Err(RpcError::Failed(format!(
                    "Cannot land isolated task '{}': Navigator target checkout '{}' is not a Git repository",
                    task.id,
                    target_cwd.display()
                )));
            }
            (GitToplevel::Indeterminate, _) => {
                return Err(RpcError::Failed(format!(
                    "Cannot land isolated task '{}': failed to determine Git repository top-level for worktree path '{}'",
                    task.id, path
                )));
            }
            (_, GitToplevel::Indeterminate) => {
                return Err(RpcError::Failed(format!(
                    "Cannot land isolated task '{}': failed to determine Git repository top-level for Navigator target checkout '{}'",
                    task.id,
                    target_cwd.display()
                )));
            }
        }
    }

    match resolved_path {
        Some(path) => {
            if !Path::new(&path).exists() {
                return Err(RpcError::Failed(format!(
                    "Cannot land task '{}': worker checkout path '{}' does not exist",
                    task.id, path
                )));
            }
            if same_git_checkout(Path::new(&path), target_cwd) {
                Ok(LocalLandingSource::InPlace)
            } else {
                Ok(LocalLandingSource::Worktree(path))
            }
        }
        None => {
            // Only reached when `!requires_isolated_worktree` and `worker_chat_id` is absent
            // (e.g. a read-only or unassigned task with no isolated target/worker).
            Ok(LocalLandingSource::InPlace)
        }
    }
}

/// Acquires `registration_lock` (when present) and `board_lock` in the global
/// deadlock-free lock order (`registration_lock` -> `board_lock`), executes `f`,
/// and releases `board_lock` before `registration_lock`.
fn with_registration_and_board_lock<T>(
    store: &NavigatorStore,
    reg_lock: Option<&Arc<Mutex<()>>>,
    board_chat_id: &str,
    f: impl FnOnce() -> T,
) -> T {
    let _reg_guard =
        reg_lock.map(|l| l.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let board_lock = store.board_lock(board_chat_id);
    let _board_guard = board_lock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f()
}

#[cfg(test)]
fn path_matches_navigator_cwd(candidate: &Path, nav_cwds: &[&str]) -> bool {
    path_matches_navigator_cwd_with_storage(candidate, nav_cwds, None)
}

/// Checks optimistic concurrency preconditions for `UpsertMissionBoard`.
fn check_board_optimistic_lock(
    existing: Option<&MissionBoard>,
    expected_updated_at: Option<DateTime<Utc>>,
    expect_absent: bool,
) -> Result<(), RpcError> {
    if let Some(expected) = expected_updated_at {
        match existing {
            Some(cur) if cur.updated_at == expected => Ok(()),
            Some(cur) => Err(RpcError::Failed(format!(
                "MISSION_BOARD_CONFLICT: Mission Board was concurrently modified (expected {}, current {})",
                expected.to_rfc3339(),
                cur.updated_at.to_rfc3339()
            ))),
            None => Err(RpcError::Failed(format!(
                "MISSION_BOARD_CONFLICT: Mission Board no longer exists (expected {})",
                expected.to_rfc3339()
            ))),
        }
    } else if expect_absent
        && let Some(cur) = existing
    {
        Err(RpcError::Failed(format!(
            "MISSION_BOARD_CONFLICT: Mission Board already exists (current {})",
            cur.updated_at.to_rfc3339()
        )))
    } else {
        Ok(())
    }
}

/// Checks whether a newly provisioned worktree is definitely unreferenced across all
/// inspected Mission Boards. Any board read failure is conservatively treated as referenced
/// (`false`) so failed reads never trigger worktree deletion.
fn boards_confirm_worktree_unreferenced<E>(
    boards: impl IntoIterator<Item = Result<Option<MissionBoard>, E>>,
    worktree_id: &str,
    worktree_path: &str,
) -> bool {
    for result in boards {
        match result {
            Ok(Some(board)) => {
                if board.tasks.iter().any(|t| {
                    t.worktree_id.as_deref() == Some(worktree_id)
                        || t.worktree_path.as_deref() == Some(worktree_path)
                }) {
                    return false;
                }
            }
            Ok(None) => {}
            Err(_) => return false,
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContinueWakeOutcome {
    Woken,
    QueueWhileRunning,
}

fn interpret_continue_wake_result(
    result: Result<bool, crate::EngineError>,
    turn_in_flight: bool,
) -> Result<ContinueWakeOutcome, RpcError> {
    match result {
        Ok(true) => Ok(ContinueWakeOutcome::Woken),
        Ok(false) if turn_in_flight => Ok(ContinueWakeOutcome::QueueWhileRunning),
        Ok(false) => Err(RpcError::Failed(
            "Navigator guardrails updated, but failed to wake Navigator (wake dispatch unavailable)"
                .into(),
        )),
        Err(e) => Err(RpcError::Failed(format!(
            "Navigator guardrails updated, but failed to wake Navigator: {e}"
        ))),
    }
}

/// Steering an already-running worker with an open in-flight delegation must NOT
/// re-trigger `RetryLimit` or pause the in-flight attempt.
fn should_check_retry_limit<'a>(
    matching: Option<&'a RegisteredBinding>,
    is_steer: bool,
    already_in_flight: bool,
) -> Option<&'a str> {
    if is_steer && already_in_flight {
        return None;
    }
    matching
        .filter(|b| b.role != MissionRole::Reviewer)
        .map(|b| b.task_id.as_str())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkerRegistrationCheck {
    matching: Option<RegisteredBinding>,
    role_cap: Option<(String, u32)>,
}

fn check_worker_registration_with_slot_status(
    preset: &CrewPreset,
    tasks: &[MissionTask],
    open_children: &[(&str, Option<&ChatConfig>)],
    child_id: &str,
    config: Option<&ChatConfig>,
) -> Result<WorkerRegistrationCheck, String> {
    // The board supplies role bindings. Only open dispatched delegations consume thread slots.
    let binding = |id: &str| {
        tasks.iter().find_map(|task| {
            if task.reviewer_chat_id.as_deref() == Some(id) {
                Some((task, MissionRole::Reviewer, "reviewer"))
            } else if task.worker_chat_id.as_deref() == Some(id) {
                Some((task, task.role, task.effective_role_name()))
            } else {
                None
            }
        })
    };
    let matching = binding(child_id);
    let effective_role = match matching {
        Some((_, role, role_name)) => {
            if role.is_read_only() && config.map(|c| c.sandbox) != Some(SandboxLevel::ReadOnly) {
                return Err(format!(
                    "Cannot register {role_name} worker without a read-only sandbox."
                ));
            }
            Some(role_name)
        }
        None if config.map(|c| c.sandbox) == Some(SandboxLevel::ReadOnly) => None,
        None => Some("implementer"),
    };
    let harness = config
        .map(|c| c.harness)
        .or_else(|| matching.and_then(|(task, _, _)| task.harness))
        .ok_or("Cannot verify worker harness for fleet registration")?;
    let mut role_cap: Option<(String, u32)> = None;
    if let Some(role_name) = effective_role {
        // Validate harness policy, known role, and enabled flag immediately (never queue invalid dispatches).
        if !preset.allows_harness(harness) {
            return Err(format!(
                "Fleet {} disallows {}. Choose an allowed harness.",
                preset.name,
                harness.as_str()
            ));
        }
        if !preset.is_known_role(role_name) {
            return Err(format!(
                "Unknown role '{role_name}' in fleet {}. Use a built-in role or declare the custom role in the active fleet preset.",
                preset.name
            ));
        }
        if let Some(spec) = preset.role_spec(role_name) {
            if !spec.enabled {
                return Err(format!(
                    "Role {role_name} is disabled in fleet {}.",
                    preset.name
                ));
            }
            if let Some(cap) = spec.max_threads {
                let active = open_children
                    .iter()
                    .filter(|(id, child_cfg)| {
                        let child_role = match binding(id) {
                            Some((_, _, name)) => Some(name),
                            None if child_cfg.map(|c| c.sandbox)
                                == Some(SandboxLevel::ReadOnly) =>
                            {
                                None
                            }
                            None => Some("implementer"),
                        };
                        child_role.is_some_and(|r| r.eq_ignore_ascii_case(role_name))
                    })
                    .count();
                if active >= cap as usize {
                    role_cap = Some((role_name.to_owned(), cap));
                }
            }
        }
    } else if !preset.allows_harness(harness) {
        return Err(format!(
            "Fleet {} disallows {}. Choose an allowed harness.",
            preset.name,
            harness.as_str()
        ));
    }
    Ok(WorkerRegistrationCheck {
        matching: matching.map(|(task, role, _)| RegisteredBinding {
            task_id: task.id.clone(),
            role,
        }),
        role_cap,
    })
}

#[cfg(test)]
fn check_worker_registration(
    preset: &CrewPreset,
    tasks: &[MissionTask],
    open_children: &[(&str, Option<&ChatConfig>)],
    child_id: &str,
    config: Option<&ChatConfig>,
) -> Result<Option<RegisteredBinding>, String> {
    let checked = check_worker_registration_with_slot_status(
        preset,
        tasks,
        open_children,
        child_id,
        config,
    )?;
    if let Some((role, cap)) = checked.role_cap {
        return Err(format!(
            "Role {role} has reached maxThreads={cap}. Wait for a worker to finish."
        ));
    }
    Ok(checked.matching)
}

fn resolve_crew_context<'a>(
    chats: &'a [Chat],
    chat_id: Option<&str>,
) -> (Option<&'a NavigatorConfig>, AccessMode) {
    let chat = chat_id.and_then(|id| chats.iter().find(|c| c.id == id));
    let root_nav = chat_id.and_then(|id| root_navigator_chat(chats, id));
    let nav_cfg = root_nav
        .and_then(|c| c.navigator.as_deref())
        .or_else(|| chat.and_then(|c| c.navigator.as_deref()));
    let access = root_nav
        .and_then(|c| c.config.as_ref())
        .or_else(|| chat.and_then(|c| c.config.as_ref()))
        .map(|config| config.access)
        .unwrap_or(AccessMode::AutoAcceptEdits);
    (nav_cfg, access)
}

fn clear_board_pause(
    board: &mut MissionBoard,
    pause_reason: Option<&MissionPauseReason>,
    extra_retries: Option<u32>,
) {
    board.status = MissionStatus::Active;
    board.pause_reason = None;
    if let Some(extra) = extra_retries.filter(|&n| n > 0) {
        let paused_retry_task = match pause_reason {
            Some(MissionPauseReason::RetryLimit { task_id, .. }) => Some(task_id.as_str()),
            _ => None,
        };
        for t in &mut board.tasks {
            if t.max_attempts > 0
                && (!t.status.is_terminal() || paused_retry_task == Some(t.id.as_str()))
            {
                t.max_attempts = t.attempts.max(t.max_attempts).saturating_add(extra).min(10);
            }
        }
    }
    board.updated_at = next_board_timestamp(Some(board.updated_at));
}

fn apply_continue_adjustments_to_tree(
    nav_cfg: &mut NavigatorConfig,
    eff: &EffectiveNavigatorConfig,
    target_board: Option<&mut MissionBoard>,
    root_board: Option<&mut MissionBoard>,
    spent_usd: f64,
    p: &ContinueNavigatorParams,
) -> (bool, bool) {
    let target_pause = target_board.as_deref().and_then(|b| b.pause_reason.clone());
    let root_pause = root_board.as_deref().and_then(|b| b.pause_reason.clone());
    let pause_reason = target_pause.clone().or_else(|| root_pause.clone());
    if let Some(extra) = p.extra_retries.filter(|&n| n > 0) {
        nav_cfg.max_retries_per_task =
            Some(eff.max_retries_per_task.saturating_add(extra).clamp(1, 10));
    }
    if let Some(extra) = p.extra_concurrency.filter(|&n| n > 0) {
        nav_cfg.max_concurrent_workers =
            Some(eff.max_concurrent_workers.saturating_add(extra).clamp(1, 12));
    }
    if let Some(extra) = p.extra_depth.filter(|&n| n > 0) {
        nav_cfg.max_depth = Some(eff.max_depth.saturating_add(extra).clamp(1, 3));
    }
    if let Some(extra) = p.extra_budget_usd
        && extra.is_finite()
        && extra > 0.0
        && let Some(cur) = eff.soft_budget_usd
    {
        let pause_spent = [target_pause.as_ref(), root_pause.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|reason| match reason {
                MissionPauseReason::SoftBudget { spent_usd, .. } => Some(*spent_usd),
                _ => None,
            })
            .fold(0.0f64, f64::max);
        let base = cur.max(spent_usd).max(pause_spent);
        nav_cfg.soft_budget_usd = Some(((base + extra) * 1000.0).round() / 1000.0);
    }

    let mut target_changed = false;
    if let Some(board) = target_board {
        clear_board_pause(
            board,
            target_pause.as_ref().or(pause_reason.as_ref()),
            p.extra_retries,
        );
        target_changed = true;
    }

    let mut root_changed = false;
    if let Some(board) = root_board
        && (board.status == MissionStatus::PausedGuardrail || board.pause_reason.is_some())
    {
        clear_board_pause(
            board,
            root_pause.as_ref().or(pause_reason.as_ref()),
            p.extra_retries,
        );
        root_changed = true;
    }
    (target_changed, root_changed)
}

#[cfg(test)]
fn apply_continue_adjustments(
    nav_cfg: &mut NavigatorConfig,
    eff: &EffectiveNavigatorConfig,
    board: Option<&mut MissionBoard>,
    spent_usd: f64,
    p: &ContinueNavigatorParams,
) {
    apply_continue_adjustments_to_tree(nav_cfg, eff, board, None, spent_usd, p);
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ListCrewParams {
    #[serde(default)]
    chat_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatIdParams {
    chat_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpsertMissionBoardParams {
    chat_id: String,
    board: MissionBoard,
    #[serde(default)]
    expected_updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    expect_absent: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LandMissionTaskParams {
    chat_id: String,
    task_id: String,
    #[serde(default)]
    commit_message: Option<String>,
    #[serde(default)]
    skip_review_check: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscardMissionTaskParams {
    chat_id: String,
    task_id: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContinueNavigatorParams {
    chat_id: String,
    #[serde(default)]
    extra_retries: Option<u32>,
    #[serde(default)]
    extra_budget_usd: Option<f64>,
    #[serde(default)]
    extra_concurrency: Option<u32>,
    #[serde(default)]
    extra_depth: Option<u8>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreMissionWorktreeParams {
    chat_id: String,
    task_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportGitBundleParams {
    cwd: String,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    commit_message: Option<String>,
}

struct ProbedCrewHarness {
    descriptor: crate::registry::HarnessDescriptor,
    enabled: bool,
    connected: bool,
    headroom: HeadroomTier,
    headroom_note: Option<String>,
}

impl ProbedCrewHarness {
    fn eligibility(&self) -> CrewHarnessEligibility {
        CrewHarnessEligibility {
            harness: self.descriptor.id,
            installed: self.descriptor.installed,
            enabled: self.enabled,
            connected: self.connected,
        }
    }
}

impl EngineRpc {
    pub(super) fn navigator_store(&self) -> NavigatorStore {
        self.sessions
            .navigator()
            .unwrap_or_else(|| NavigatorStore::open(self.repos.data_dir()))
    }

    pub(super) fn record_provisioned_worktree(&self, chat_id: &str, worktree_id: &str) {
        let mut map = self
            .provisioned_worktrees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.len() >= 512 {
            map.clear();
        }
        map.insert(chat_id.to_owned(), worktree_id.to_owned());
    }

    pub(super) fn take_provisioned_worktree(&self, chat_id: &str, worktree_id: &str) -> bool {
        let mut map = self
            .provisioned_worktrees
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.get(chat_id).map(String::as_str) == Some(worktree_id) {
            map.remove(chat_id);
            true
        } else {
            false
        }
    }

    const AUTO_WRITER_RESERVATION_TTL: std::time::Duration = std::time::Duration::from_secs(30);

    fn prune_pending_auto_writers(
        map: &mut std::collections::HashMap<String, Vec<(String, std::time::Instant)>>,
        now: std::time::Instant,
    ) {
        map.retain(|_, entries| {
            entries.retain(|(_, ts)| {
                now.saturating_duration_since(*ts) < Self::AUTO_WRITER_RESERVATION_TTL
            });
            !entries.is_empty()
        });
    }

    pub(super) fn record_pending_auto_writer(&self, parent_chat_id: &str, child_chat_id: &str) {
        let now = std::time::Instant::now();
        let mut map = self
            .pending_auto_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_pending_auto_writers(&mut map, now);
        let entry = map.entry(parent_chat_id.to_owned()).or_default();
        entry.retain(|(cid, _)| cid != child_chat_id);
        entry.push((child_chat_id.to_owned(), now));
    }

    pub(super) fn clear_pending_auto_writer(&self, child_chat_id: &str) {
        let mut map = self
            .pending_auto_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, entries| {
            entries.retain(|(cid, _)| cid != child_chat_id);
            !entries.is_empty()
        });
    }

    pub(super) fn decide_auto_worktree_and_reserve(
        &self,
        parent_chat_id: &str,
        child_chat_id: &str,
    ) -> bool {
        let now = std::time::Instant::now();
        let chats = self.workspace.read_chats().unwrap_or_default();
        let mut map = self
            .pending_auto_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_pending_auto_writers(&mut map, now);
        let open_writer_ids: HashSet<String> = self
            .sessions
            .delegations()
            .held_for(parent_chat_id)
            .into_iter()
            .filter(|t| t.is_open() && t.child_chat_id != child_chat_id)
            .filter(|t| {
                chats
                    .iter()
                    .find(|c| c.id == t.child_chat_id)
                    .and_then(|c| c.config.as_ref())
                    .is_none_or(|cfg| cfg.sandbox != SandboxLevel::ReadOnly)
            })
            .map(|t| t.child_chat_id)
            .collect();
        let entry = map.entry(parent_chat_id.to_owned()).or_default();
        let pending_other = entry
            .iter()
            .filter(|(cid, _)| cid != child_chat_id && !open_writer_ids.contains(cid))
            .count();
        let wants_worktree = (open_writer_ids.len() + pending_other) >= 1;
        entry.retain(|(cid, _)| cid != child_chat_id);
        entry.push((child_chat_id.to_owned(), now));
        wants_worktree
    }

    async fn probe_crew_harnesses(&self) -> Vec<ProbedCrewHarness> {
        self.probe_crew_harnesses_with_status().await.0
    }

    async fn probe_crew_harnesses_with_status(&self) -> (Vec<ProbedCrewHarness>, bool) {
        let accounts = match self.agent_accounts.list(false).await {
            Ok(snapshot) => Some(snapshot),
            Err(err) => {
                tracing::warn!(
                    %err,
                    "failed to discover agent accounts for navigator fleet probe; marking account-backed providers disconnected"
                );
                None
            }
        };
        let accounts_available = accounts.is_some();
        let mut out = Vec::new();
        for info in self.registry.descriptors() {
            let enabled =
                info.enabled.unwrap_or(info.installed) && info.id != HarnessId::Mock;
            let connected = evaluate_crew_harness_connected(
                info.id,
                info.installed,
                enabled,
                accounts.as_ref(),
            );
            let mut max_used: Option<(f32, String)> = None;
            if let Some(snapshot) = accounts.as_ref() {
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
            out.push(ProbedCrewHarness {
                descriptor: info,
                enabled,
                connected,
                headroom,
                headroom_note,
            });
        }
        (out, accounts_available)
    }

    fn update_mission_board_atomic<T>(
        &self,
        chat_id: &str,
        f: impl FnOnce(&mut MissionBoard) -> Result<T, RpcError>,
    ) -> Result<(MissionBoard, T), RpcError> {
        let store = self.navigator_store();
        let lock = store.board_lock(chat_id);
        let _guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut board = self
            .doc_host
            .mission_board(chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("No Mission Board recorded for this chat".into()))?;
        let prev_updated_at = board.updated_at;
        let out = f(&mut board)?;
        board.updated_at = next_board_timestamp(Some(prev_updated_at));
        self.doc_host
            .set_mission_board(chat_id, &board)
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        drop(_guard);
        store.notify_mission_changed(chat_id);
        Ok((board, out))
    }

    fn update_mission_board_atomic_clearing_retries<T>(
        &self,
        chat_id: &str,
        task_id: &str,
        f: impl FnOnce(&mut MissionBoard) -> Result<T, RpcError>,
    ) -> Result<(MissionBoard, T), RpcError> {
        let reg_lock = self.navigator_registration_lock(chat_id)?;
        let store = self.navigator_store();
        let (board, out) = with_registration_and_board_lock(
            &store,
            reg_lock.as_ref(),
            chat_id,
            || {
                let mut board = self
                    .doc_host
                    .mission_board(chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
                    .ok_or_else(|| {
                        RpcError::Failed("No Mission Board recorded for this chat".into())
                    })?;
                let prev_updated_at = board.updated_at;
                let out = f(&mut board)?;
                board.updated_at = next_board_timestamp(Some(prev_updated_at));
                self.doc_host
                    .set_mission_board(chat_id, &board)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                store.clear_pending_retries_for_task(chat_id, task_id);
                Ok::<_, RpcError>((board, out))
            },
        )?;
        store.notify_mission_changed(chat_id);
        Ok((board, out))
    }

    fn navigator_write_unlocked(
        &self,
        root_nav_id: &str,
        policy: zeron_proto::NavigatorWritePolicy,
        board: &MissionBoard,
    ) -> bool {
        let chats = self.workspace.read_chats().unwrap_or_default();
        let open_children = self
            .sessions
            .delegations()
            .held()
            .iter()
            .filter(|t| {
                t.is_open()
                    && root_navigator_chat(&chats, &t.parent_chat_id)
                        .is_some_and(|root| root.id == root_nav_id)
            })
            .count();
        navigator_write_phase(policy, Some(board), open_children)
            == NavigatorWritePhase::WritableQuiescent
    }

    pub(super) async fn handle_navigator(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Option<RpcReply>, RpcError> {
        match method {
            methods::GET_NAVIGATOR_SETTINGS => {
                let store = self.navigator_store();
                let settings = store.settings();
                let all_presets = settings.all_presets();
                Ok(Some(RpcReply::value(&json!({
                    "settings": settings,
                    "allPresets": all_presets,
                }))?))
            }
            methods::SET_NAVIGATOR_SETTINGS => {
                let next: NavigatorSettings = parse_params(params)?;
                let store = self.navigator_store();
                let saved = store
                    .set_settings(next)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                let all_presets = saved.all_presets();
                Ok(Some(RpcReply::value(&json!({
                    "settings": saved,
                    "allPresets": all_presets,
                }))?))
            }
            methods::LIST_CREW => {
                let p: ListCrewParams = parse_params(params).unwrap_or_default();
                let snap = self.build_crew_snapshot(p.chat_id.as_deref()).await?;
                Ok(Some(RpcReply::value(&snap)?))
            }
            methods::GET_MISSION_BOARD => {
                let p: ChatIdParams = parse_params(params)?;
                let board = self
                    .doc_host
                    .mission_board(&p.chat_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                Ok(Some(RpcReply::value(&json!({
                    "chatId": p.chat_id,
                    "board": board,
                }))?))
            }
            methods::WATCH_MISSION_BOARD => {
                let p: ChatIdParams = parse_params(params)?;
                Ok(Some(self.watch_mission_board(p.chat_id)?))
            }
            methods::UPSERT_MISSION_BOARD => {
                let p: UpsertMissionBoardParams = parse_params(params)?;
                let mut board = p.board;
                if board.mission_id.trim().is_empty() {
                    board.mission_id = format!("m-{}", &uuid::Uuid::new_v4().to_string()[..8]);
                }
                let reg_lock = self.navigator_registration_lock(&p.chat_id)?;
                let store = self.navigator_store();
                with_registration_and_board_lock(&store, reg_lock.as_ref(), &p.chat_id, || {
                    let existing = self
                        .doc_host
                        .mission_board(&p.chat_id)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    check_board_optimistic_lock(
                        existing.as_ref(),
                        p.expected_updated_at,
                        p.expect_absent,
                    )?;
                    board.updated_at =
                        next_board_timestamp(existing.as_ref().map(|b| b.updated_at));
                    self.doc_host
                        .set_mission_board(&p.chat_id, &board)
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    for task in &board.tasks {
                        let prev_attempts = existing
                            .as_ref()
                            .and_then(|b| b.task(&task.id))
                            .map_or(0, |t| t.attempts);
                        if task.attempts > prev_attempts {
                            let delta = (task.attempts - prev_attempts) as usize;
                            store.release_pending_retries_for_task(&p.chat_id, &task.id, delta);
                        }
                        if task.status.is_terminal() {
                            store.clear_pending_retries_for_task(&p.chat_id, &task.id);
                        }
                    }
                    if let Some(prev_board) = existing.as_ref() {
                        for prev_task in &prev_board.tasks {
                            if board.task(&prev_task.id).is_none() {
                                store.clear_pending_retries_for_task(&p.chat_id, &prev_task.id);
                            }
                        }
                    }
                    Ok::<_, RpcError>(())
                })?;
                store.notify_mission_changed(&p.chat_id);
                Ok(Some(RpcReply::value(&json!({
                    "ok": true,
                    "board": board,
                }))?))
            }
            methods::LAND_MISSION_TASK => {
                let p: LandMissionTaskParams = parse_params(params)?;
                let reply = self.land_mission_task(p).await?;
                Ok(Some(RpcReply::value(&reply)?))
            }
            methods::DISCARD_MISSION_TASK => {
                let p: DiscardMissionTaskParams = parse_params(params)?;
                let reply = self.discard_mission_task(p).await?;
                Ok(Some(RpcReply::value(&reply)?))
            }
            methods::CONTINUE_NAVIGATOR => {
                let p: ContinueNavigatorParams = parse_params(params)?;
                let reply = self.continue_navigator(p).await?;
                Ok(Some(RpcReply::value(&reply)?))
            }
            methods::RESTORE_MISSION_WORKTREE => {
                let p: RestoreMissionWorktreeParams = parse_params(params)?;
                let reply = self.restore_mission_worktree(p).await?;
                Ok(Some(RpcReply::value(&reply)?))
            }
            methods::EXPORT_GIT_BUNDLE => {
                let p: ExportGitBundleParams = parse_params(params)?;
                let msg = p
                    .commit_message
                    .unwrap_or_else(|| "navigator: commit worker changes".into());
                let bundle = self
                    .repos
                    .export_git_bundle(Path::new(&p.cwd), p.base.as_deref(), &msg)
                    .await
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                Ok(Some(RpcReply::value(&bundle)?))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn navigator_registration_lock(
        &self,
        parent_chat_id: &str,
    ) -> Result<Option<Arc<Mutex<()>>>, RpcError> {
        let chats = self
            .workspace
            .read_chats()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        Ok(root_navigator_chat(&chats, parent_chat_id)
            .map(|root| self.navigator_store().registration_lock(&root.id)))
    }

    /// Atomically checks Navigator guardrails/crew caps, invokes `register` to
    /// record the delegated task, and reserves any pending retry slot while
    /// continuously holding `registration_lock` -> `board_lock` (never reversed!).
    /// Returns `(outcome, task)` with `steered_active_turn = true` only when this
    /// registration is a genuine retry-exempt steer into an already-running,
    /// steerable active turn.
    pub(super) fn register_delegated_with_navigator_guardrails<F>(
        &self,
        parent_chat_id: &str,
        child_chat_id: &str,
        is_steer: bool,
        register: F,
    ) -> Result<(RegisterGuardrailOutcome, zeron_proto::DelegatedTask), RpcError>
    where
        F: FnOnce(bool) -> Result<zeron_proto::DelegatedTask, RpcError>,
    {
        let reg_lock = self.navigator_registration_lock(parent_chat_id)?;
        let _reg_guard = reg_lock
            .as_ref()
            .map(|l| l.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        let chats = self
            .workspace
            .read_chats()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let Some(root_nav) = root_navigator_chat(&chats, parent_chat_id) else {
            let steered_active_turn = is_steer && self.sessions.can_steer_active_turn(child_chat_id);
            let task = register(false)?;
            return Ok((
                RegisterGuardrailOutcome {
                    steered_active_turn,
                    queued_for_slot: false,
                },
                task,
            ));
        };
        let store = self.navigator_store();
        let eff = store.effective(root_nav.navigator.as_deref());
        let caller_depth = chat_depth(&chats, parent_chat_id);
        let held = self.sessions.delegations().held();
        let open_delegation_ids: HashSet<String> = held
            .iter()
            .filter(|t| t.is_open())
            .map(|t| t.task_id.clone())
            .collect();
        let already_in_flight = held.iter().any(|t| {
            t.is_open()
                && !t.awaiting_slot
                && t.parent_chat_id == parent_chat_id
                && t.child_chat_id == child_chat_id
        });
        let active_steerable_turn =
            already_in_flight && self.sessions.can_steer_active_turn(child_chat_id);
        let genuine_steer = is_steer && active_steerable_turn;
        // Re-registering the same child replaces its existing delegation in register().
        let total_open_children: Vec<&zeron_proto::DelegatedTask> = held
            .iter()
            .filter(|t| {
                t.is_open()
                    && t.child_chat_id != child_chat_id
                    && root_navigator_chat(&chats, &t.parent_chat_id)
                        .is_some_and(|r| r.id == root_nav.id)
            })
            .collect();
        let dispatched_children: Vec<(&str, Option<&ChatConfig>)> = total_open_children
            .iter()
            .filter(|t| !t.awaiting_slot)
            .map(|t| {
                let cfg = chats
                    .iter()
                    .find(|c| c.id == t.child_chat_id)
                    .and_then(|c| c.config.as_ref());
                (t.child_chat_id.as_str(), cfg)
            })
            .collect();
        let dispatched_workers = dispatched_children.len() as u32;
        let spent_usd = tree_spent_usd(&chats, &root_nav.id);
        let board_owner_id = if parent_chat_id != root_nav.id
            && self
                .doc_host
                .mission_board(parent_chat_id)
                .map_err(|e| RpcError::Failed(e.to_string()))?
                .is_some()
        {
            parent_chat_id.to_string()
        } else {
            root_nav.id.clone()
        };
        // Lock order is strictly `registration_lock` -> `board_lock` (matching doc_host).
        let owner_lock = store.board_lock(&board_owner_id);
        let owner_guard = owner_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let board = self
            .doc_host
            .mission_board(&board_owner_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        // Collect tasks across ALL Navigator boards in the tree so sibling sub-Navigators'
        // open workers are resolved to their real roles (including custom roles & reviewers)
        // when enforcing per-role `maxThreads`.
        let mut tree_tasks: Vec<MissionTask> = board
            .as_ref()
            .map(|b| b.tasks.clone())
            .unwrap_or_default();
        for nav_id in navigator_tree_chat_ids(&chats, &root_nav.id) {
            if nav_id == board_owner_id {
                continue;
            }
            if let Some(other_board) = self
                .doc_host
                .mission_board(nav_id)
                .map_err(|e| RpcError::Failed(e.to_string()))?
            {
                tree_tasks.extend(other_board.tasks);
            }
        }
        let config = chats
            .iter()
            .find(|chat| chat.id == child_chat_id)
            .and_then(|chat| chat.config.as_ref());
        let reg_check = check_worker_registration_with_slot_status(
            &eff.crew_preset,
            &tree_tasks,
            &dispatched_children,
            child_chat_id,
            config,
        )
        .map_err(RpcError::Failed)?;
        let matching = reg_check.matching;
        let retry_task_id =
            should_check_retry_limit(matching.as_ref(), is_steer, active_steerable_turn);
        let pending_task_attempts = retry_task_id
            .map(|tid| store.pending_retry_count(&board_owner_id, tid, Some(&open_delegation_ids)))
            .unwrap_or(0);
        // Enforce hard guardrails FIRST (DepthLimit, RetryLimit, SoftBudget) by passing
        // active_workers = 0 so ConcurrencyCap never masks them.
        if let Err(reason) = check_dispatch_guardrails_with_pending(
            &eff,
            board.as_ref(),
            0,
            caller_depth,
            spent_usd,
            retry_task_id,
            pending_task_attempts,
        ) {
            if let Some(mut latest) = board {
                apply_guardrail_pause(&mut latest, reason.clone());
                self.doc_host
                    .set_mission_board(&board_owner_id, &latest)
                    .map_err(|e| {
                        RpcError::Failed(format!(
                            "Navigator paused by guardrail ({reason:?}), and failed to persist Mission Board pause state: {e}"
                        ))
                    })?;
                drop(owner_guard);
                drop(_reg_guard);
                store.notify_mission_changed(&board_owner_id);
            }
            return Err(RpcError::Failed(format!(
                "Navigator paused by guardrail ({reason:?}). Ask the user to Continue or adjust guardrails before dispatching more work."
            )));
        }
        let at_global_cap = dispatched_workers >= eff.max_concurrent_workers;
        let at_role_cap = reg_check.role_cap.is_some();
        let queued_for_slot = !genuine_steer && (at_global_cap || at_role_cap);
        if queued_for_slot {
            let queue_limit = eff.max_concurrent_workers.saturating_mul(4).max(24);
            if (total_open_children.len() as u32) >= queue_limit {
                let reason = MissionPauseReason::ConcurrencyCap {
                    limit: eff.max_concurrent_workers,
                };
                if let Some(mut latest) = board {
                    apply_guardrail_pause(&mut latest, reason.clone());
                    self.doc_host
                        .set_mission_board(&board_owner_id, &latest)
                        .map_err(|e| {
                            RpcError::Failed(format!(
                                "Navigator paused by guardrail ({reason:?}), and failed to persist Mission Board pause state: {e}"
                            ))
                        })?;
                    drop(owner_guard);
                    drop(_reg_guard);
                    store.notify_mission_changed(&board_owner_id);
                }
                return Err(RpcError::Failed(format!(
                    "Navigator paused by guardrail ({reason:?}). Ask the user to Continue or adjust guardrails before dispatching more work."
                )));
            }
        }
        let pending_retry_target = retry_task_id
            .filter(|tid| board.as_ref().is_some_and(|b| b.task(tid).is_some()))
            .map(|tid| (board_owner_id, tid.to_owned()));
        // Register the delegation and reserve the pending retry slot while STILL holding
        // both `registration_lock` and `board_lock` so concurrent registers and steer
        // fallbacks cannot race for the last retry slot.
        let task = register(queued_for_slot)?;
        if let Some((ref owner_id, ref mission_task_id)) = pending_retry_target {
            store.reserve_pending_retry(&task.task_id, owner_id, mission_task_id, child_chat_id);
        }
        drop(owner_guard);
        drop(_reg_guard);
        Ok((
            RegisterGuardrailOutcome {
                steered_active_turn: genuine_steer,
                queued_for_slot,
            },
            task,
        ))
    }

    pub(super) async fn sweep_navigator_worktrees_on_archive(
        &self,
        chat_id: &str,
        reclaim_worktree_id: Option<&str>,
    ) {
        let Ok(Some(chat)) = self.workspace.chat(chat_id) else {
            return;
        };
        if !chat.is_navigator() {
            // ONLY reclaim a worktree explicitly marked as freshly provisioned for THIS
            // dispatch (e.g. guardrail/delivery rejection). Never infer ownership from an
            // empty child chat or its `cwd`, and never treat failed board/ancestry reads
            // or missing Navigator cwds as safe to reclaim (fail CLOSED).
            let Some(req_id) = reclaim_worktree_id else {
                return;
            };
            if !self.take_provisioned_worktree(chat_id, req_id) {
                return;
            }
            let Some(wt_path) = chat.cwd.as_deref() else {
                return;
            };
            let Ok(chats) = self.workspace.read_chats() else {
                return;
            };
            let Some(root_nav) = root_navigator_chat(&chats, chat_id) else {
                return;
            };
            let Some(protected_cwds) = collect_protected_navigator_cwds(&chats, chat_id, None)
            else {
                return;
            };
            if path_matches_navigator_cwd_with_storage(
                Path::new(wt_path),
                &protected_cwds,
                Some(self.repos.storage()),
            ) {
                return;
            }
            let mut board_ids = navigator_tree_chat_ids(&chats, &root_nav.id);
            if let Some(parent_id) = chat.parent_chat_id.as_deref()
                && !board_ids.contains(&parent_id)
            {
                board_ids.push(parent_id);
            }
            let board_results: Vec<_> = board_ids
                .into_iter()
                .map(|id| self.doc_host.mission_board(id))
                .collect();
            if !boards_confirm_worktree_unreferenced(board_results, req_id, wt_path) {
                return;
            }
            let _ = self
                .repos
                .storage()
                .reclaim_ephemeral_by_id(req_id, Some(Path::new(wt_path)))
                .await;
            return;
        }
        let Ok(Some(board)) = self.doc_host.mission_board(chat_id) else {
            return;
        };
        let Ok(chats) = self.workspace.read_chats() else {
            return;
        };
        let Some(nav_cwds) =
            collect_protected_navigator_cwds(&chats, chat_id, chat.cwd.as_deref())
        else {
            return;
        };
        let mut hibernated_ids = Vec::new();
        for task in &board.tasks {
            if task.worktree_hibernated {
                continue;
            }
            if !matches!(
                task.status,
                MissionTaskStatus::Landed | MissionTaskStatus::Cancelled
            ) {
                continue;
            }
            let Some(path) = task.worktree_path.as_deref() else {
                continue;
            };
            if path_matches_navigator_cwd_with_storage(
                Path::new(path),
                &nav_cwds,
                Some(self.repos.storage()),
            ) {
                continue;
            }
            let allow_unmerged = task.status == MissionTaskStatus::Cancelled;
            if self
                .repos
                .storage()
                .hibernate_ephemeral(Path::new(path), allow_unmerged)
                .await
                .unwrap_or(false)
            {
                hibernated_ids.push(task.id.clone());
            }
        }
        if !hibernated_ids.is_empty() {
            let _ = self.update_mission_board_atomic(chat_id, |latest| {
                for id in &hibernated_ids {
                    if let Some(task) = latest.task_mut(id) {
                        task.worktree_hibernated = true;
                    }
                }
                Ok(())
            });
        }
    }

    async fn build_crew_snapshot(&self, chat_id: Option<&str>) -> Result<CrewSnapshot, RpcError> {
        let store = self.navigator_store();
        let settings = store.settings();
        let chats = if chat_id.is_some() {
            self.workspace.read_chats().unwrap_or_default()
        } else {
            Vec::new()
        };
        let (nav_cfg, navigator_access) = resolve_crew_context(&chats, chat_id);
        let eff = store.effective(nav_cfg);
        let resolved_worker_access = Some(eff.resolve_worker_access(None, navigator_access));
        let probed = self.probe_crew_harnesses().await;
        let mut harnesses = Vec::with_capacity(probed.len());
        for entry in probed {
            let info = entry.descriptor;
            let model_details: Vec<_> =
                crate::model_catalogs::peek_cached(self.repos.data_dir(), info.id)
                    .await
                    .into_iter()
                    .map(|model| CrewModelInfo {
                        id: model.id,
                        label: model.label,
                        reasoning_levels: model
                            .reasoning_levels
                            .into_iter()
                            .map(|level| format!("{level:?}").to_ascii_lowercase())
                            .collect(),
                        default: model.default,
                    })
                    .collect();
            harnesses.push(CrewHarnessDetails {
                allowed_by_preset: eff.crew_preset.allows_harness(info.id),
                status: CrewHarnessStatus {
                    harness: info.id,
                    display_name: info.name,
                    installed: info.installed,
                    enabled: entry.enabled,
                    connected: entry.connected,
                    headroom: entry.headroom,
                    headroom_note: entry.headroom_note,
                    models: model_details.iter().map(|model| model.id.clone()).collect(),
                },
                model_details,
            });
        }
        let cloud_available = self
            .workspace
            .read_devices()
            .unwrap_or_default()
            .iter()
            .any(|d| zeron_proto::is_cloud_device(&d.id, &d.platform));
        Ok(CrewSnapshot {
            preset: eff.crew_preset,
            available_presets: settings.all_presets(),
            harnesses,
            worker_access: eff.worker_access,
            resolved_worker_access,
            require_reviewer: eff.require_reviewer,
            max_concurrent_workers: eff.max_concurrent_workers,
            max_retries_per_task: eff.max_retries_per_task,
            max_depth: eff.max_depth,
            soft_budget_usd: eff.soft_budget_usd,
            land_mode: eff.land_mode,
            write_policy: eff.write_policy,
            cloud_available,
        })
    }

    fn watch_mission_board(&self, chat_id: String) -> Result<RpcReply, RpcError> {
        let initial = self
            .doc_host
            .mission_board(&chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let rx = self.navigator_store().subscribe_mission();
        let doc_host = self.doc_host.clone();
        let filter_id = chat_id.clone();
        let first = futures::stream::once(async move {
            json!({
                "chatId": chat_id,
                "board": initial,
            })
        });
        let updates = futures::stream::unfold(
            (rx, doc_host, filter_id),
            |(mut rx, doc_host, filter_id)| async move {
                loop {
                    match rx.recv().await {
                        Ok(changed_id) if changed_id == filter_id => {
                            let board = doc_host.mission_board(&filter_id).ok().flatten();
                            let val = json!({
                                "chatId": filter_id,
                                "board": board,
                            });
                            return Some((val, (rx, doc_host, filter_id)));
                        }
                        Ok(_) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let board = doc_host.mission_board(&filter_id).ok().flatten();
                            let val = json!({
                                "chatId": filter_id,
                                "board": board,
                            });
                            return Some((val, (rx, doc_host, filter_id)));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    }
                }
            },
        );
        Ok(RpcReply::Stream(Box::pin(first.chain(updates))))
    }

    async fn land_mission_task(&self, p: LandMissionTaskParams) -> Result<Value, RpcError> {
        let chats = self.workspace.read_chats().unwrap_or_default();
        let nav_chat = chats
            .iter()
            .find(|c| c.id == p.chat_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {}", p.chat_id)))?;
        let target_cwd = nav_chat
            .cwd
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| RpcError::Failed("Navigator chat has no workspace folder".into()))?
            .to_string();
        let store = self.navigator_store();
        let (nav_cfg, _) = resolve_crew_context(&chats, Some(&p.chat_id));
        let eff = store.effective(nav_cfg);
        let board = self
            .doc_host
            .mission_board(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("No Mission Board recorded for this chat".into()))?;
        let task_snapshot: MissionTask = board
            .task(&p.task_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
        let (probed, accounts_available) = self.probe_crew_harnesses_with_status().await;
        let eligibility: Vec<CrewHarnessEligibility> = probed
            .into_iter()
            .map(|h| h.eligibility())
            .collect();
        let enforce_cross_harness = accounts_available
            && eff
                .crew_preset
                .should_enforce_cross_harness_review(task_snapshot.harness, &eligibility);

        let commit_msg = p
            .commit_message
            .unwrap_or_else(|| format!("navigator({}): {}", task_snapshot.id, task_snapshot.title));

        let local_device = self.doc_host.device_id();
        let is_remote = task_snapshot
            .target_device_id
            .as_deref()
            .is_some_and(|d| d != local_device);

        // Determine source ref and current HEAD SHA (auto-committing dirty worktree edits first).
        let (source_ref, head_sha, local_wt_path) = if is_remote {
            let remote_device = task_snapshot
                .target_device_id
                .clone()
                .ok_or_else(|| RpcError::Failed("Remote worker missing target device".into()))?;
            let remote_cwd = task_snapshot
                .worktree_path
                .clone()
                .or_else(|| {
                    task_snapshot
                        .worker_chat_id
                        .as_deref()
                        .and_then(|cid| self.workspace.chat(cid).ok().flatten())
                        .and_then(|c| c.cwd)
                })
                .ok_or_else(|| RpcError::Failed("Remote worker has no recorded cwd".into()))?;
            let links = self.links.as_ref().ok_or_else(|| {
                RpcError::Failed("Peer relay unavailable for remote landing".into())
            })?;
            let client = links
                .client(&remote_device)
                .await
                .map_err(|e| RpcError::Failed(format!("dial remote worker device: {e}")))?;
            let raw = client
                .call(
                    methods::EXPORT_GIT_BUNDLE,
                    json!({
                        "cwd": remote_cwd,
                        "base": task_snapshot.base_commit,
                        "commitMessage": commit_msg,
                    }),
                )
                .await
                .map_err(|e| RpcError::Failed(format!("export remote bundle: {e}")))?;
            let exported: crate::repos::ExportedBundle = serde_json::from_value(raw)
                .map_err(|e| RpcError::Failed(format!("decode remote bundle: {e}")))?;
            let imported_ref = self
                .repos
                .import_git_bundle(
                    Path::new(&target_cwd),
                    &task_snapshot.id,
                    &exported.bundle_base64,
                )
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            (imported_ref, exported.head_sha, None)
        } else {
            let landing_source = resolve_local_landing_source(
                &task_snapshot,
                Path::new(&target_cwd),
                |cid| {
                    self.workspace
                        .chat(cid)
                        .map_err(|e| {
                            RpcError::Failed(format!(
                                "Cannot land task '{}': failed to look up worker chat '{}': {e}",
                                task_snapshot.id, cid
                            ))
                        })
                        .map(|opt| opt.map(|c| c.cwd))
                },
            )?;
            match landing_source {
                LocalLandingSource::InPlace => {
                    // Single-writer edited target checkout directly — verify reviewer if required & mark landed.
                    let head = self
                        .repos
                        .head_sha(Path::new(&target_cwd))
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    if eff.require_reviewer
                        && !p.skip_review_check
                        && !task_snapshot.role.is_read_only()
                    {
                        ensure_fresh_review(&task_snapshot, &head, enforce_cross_harness)?;
                    }
                    let (board, _) = self.update_mission_board_atomic_clearing_retries(
                        &p.chat_id,
                        &p.task_id,
                        |latest| {
                            let task = latest.task_mut(&p.task_id).ok_or_else(|| {
                                RpcError::Failed(format!("No mission task '{}'", p.task_id))
                            })?;
                            task.status = MissionTaskStatus::Landed;
                            task.landed_commit = if head.is_empty() {
                                None
                            } else {
                                Some(head.clone())
                            };
                            task.updated_at = Utc::now();
                            Ok(())
                        },
                    )?;
                    let write_unlocked =
                        self.navigator_write_unlocked(&p.chat_id, eff.write_policy, &board);
                    let mut reply = json!({
                        "status": "landed",
                        "mode": "inPlace",
                        "commit": head,
                        "hibernated": false,
                        "navigatorWriteUnlocked": write_unlocked,
                    });
                    if write_unlocked {
                        reply["note"] = json!(
                            "All mission tasks are now landed on the target branch with no active workers. Direct write and verification access unlocks on your next turn."
                        );
                    }
                    return Ok(reply);
                }
                LocalLandingSource::Worktree(wt_path) => {
                    let head = self
                        .repos
                        .commit_all_if_dirty(Path::new(&wt_path), &commit_msg)
                        .await
                        .map_err(|e| RpcError::Failed(e.to_string()))?;
                    let branch = task_snapshot.branch.clone().unwrap_or_else(|| head.clone());
                    (branch, head, Some(wt_path))
                }
            }
        };

        // Enforce fresh Reviewer approval (and cross-harness check when enabled) against exact worker HEAD SHA.
        if eff.require_reviewer && !p.skip_review_check && !task_snapshot.role.is_read_only() {
            ensure_fresh_review(&task_snapshot, &head_sha, enforce_cross_harness)?;
        }

        self.update_mission_board_atomic(&p.chat_id, |latest| {
            let task = latest
                .task_mut(&p.task_id)
                .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
            task.status = MissionTaskStatus::Landing;
            task.head_commit = Some(head_sha.clone());
            task.updated_at = Utc::now();
            Ok(())
        })?;

        match self
            .repos
            .land_branch(
                Path::new(&target_cwd),
                &source_ref,
                eff.land_mode,
                &commit_msg,
            )
            .await
            .map_err(|e| RpcError::Failed(e.to_string()))?
        {
            LandOutcome::Landed {
                commit_sha,
                diff_added,
                diff_removed,
            } => {
                let nav_cwds = collect_protected_navigator_cwds(
                    &chats,
                    &p.chat_id,
                    Some(target_cwd.as_str()),
                );
                let hibernated = match (local_wt_path.as_deref(), nav_cwds.as_deref()) {
                    (Some(wt), Some(protected))
                        if !path_matches_navigator_cwd_with_storage(
                            Path::new(wt),
                            protected,
                            Some(self.repos.storage()),
                        ) =>
                    {
                        self.repos
                            .storage()
                            .hibernate_ephemeral(Path::new(wt), false)
                            .await
                            .unwrap_or(false)
                    }
                    _ => false,
                };
                let (board, _) = self.update_mission_board_atomic_clearing_retries(
                    &p.chat_id,
                    &p.task_id,
                    |latest| {
                        let task = latest.task_mut(&p.task_id).ok_or_else(|| {
                            RpcError::Failed(format!("No mission task '{}'", p.task_id))
                        })?;
                        task.status = MissionTaskStatus::Landed;
                        task.head_commit = Some(head_sha.clone());
                        task.landed_commit = Some(commit_sha.clone());
                        task.diff_added = diff_added;
                        task.diff_removed = diff_removed;
                        task.worktree_hibernated = hibernated;
                        task.last_error = None;
                        task.updated_at = Utc::now();
                        Ok(())
                    },
                )?;
                let write_unlocked =
                    self.navigator_write_unlocked(&p.chat_id, eff.write_policy, &board);
                let mut reply = json!({
                    "status": "landed",
                    "commit": commit_sha,
                    "diffAdded": diff_added,
                    "diffRemoved": diff_removed,
                    "hibernated": hibernated,
                    "navigatorWriteUnlocked": write_unlocked,
                });
                if write_unlocked {
                    reply["note"] = json!(
                        "All mission tasks are now landed on the target branch with no active workers. Direct write and verification access unlocks on your next turn."
                    );
                }
                Ok(reply)
            }
            LandOutcome::Conflict { files, details } => {
                let err_msg = format!("Merge conflict in {}: {details}", files.join(", "));
                let _ = self.update_mission_board_atomic(&p.chat_id, |latest| {
                    let task = latest.task_mut(&p.task_id).ok_or_else(|| {
                        RpcError::Failed(format!("No mission task '{}'", p.task_id))
                    })?;
                    task.status = MissionTaskStatus::FixRequested;
                    task.last_error = Some(err_msg.clone());
                    task.updated_at = Utc::now();
                    Ok(())
                })?;
                Ok(json!({
                    "status": "conflict",
                    "files": files,
                    "branch": source_ref,
                    "headCommit": head_sha,
                    "details": details,
                    "advice": "Target checkout was left clean. Spawn a focused Integrator worker to resolve these conflicts and re-verify tests before calling mission_land again.",
                }))
            }
        }
    }

    async fn discard_mission_task(&self, p: DiscardMissionTaskParams) -> Result<Value, RpcError> {
        let chats = self
            .workspace
            .read_chats()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let nav_chat = chats
            .iter()
            .find(|c| c.id == p.chat_id)
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {}", p.chat_id)))?;
        let nav_cwds =
            collect_protected_navigator_cwds(&chats, &p.chat_id, nav_chat.cwd.as_deref());
        let board = self
            .doc_host
            .mission_board(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("No Mission Board recorded for this chat".into()))?;
        let task_snapshot = board
            .task(&p.task_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
        if let Some(worker_chat_id) = task_snapshot.worker_chat_id.as_deref() {
            crate::delegation::interrupt(&self.doc_host, worker_chat_id);
        }
        let hibernated = match (task_snapshot.worktree_path.as_deref(), nav_cwds.as_deref()) {
            (Some(wt), Some(protected))
                if !path_matches_navigator_cwd_with_storage(
                    Path::new(wt),
                    protected,
                    Some(self.repos.storage()),
                ) =>
            {
                self.repos
                    .storage()
                    .hibernate_ephemeral(Path::new(wt), true)
                    .await
                    .unwrap_or(false)
            }
            _ => false,
        };
        let reason = p.reason;
        self.update_mission_board_atomic_clearing_retries(&p.chat_id, &p.task_id, |latest| {
            let task = latest
                .task_mut(&p.task_id)
                .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
            task.status = MissionTaskStatus::Cancelled;
            task.worktree_hibernated = hibernated;
            if let Some(reason) = reason {
                task.last_error = Some(reason);
            }
            task.updated_at = Utc::now();
            Ok(())
        })?;
        Ok(json!({
            "ok": true,
            "hibernated": hibernated,
        }))
    }

    async fn continue_navigator(&self, p: ContinueNavigatorParams) -> Result<Value, RpcError> {
        let store = self.navigator_store();
        let chats = self
            .workspace
            .read_chats()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let target_chat = chats
            .iter()
            .find(|c| c.id == p.chat_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {}", p.chat_id)))?;
        let root_nav = root_navigator_chat(&chats, &p.chat_id).unwrap_or(&target_chat);
        let root_id = root_nav.id.clone();
        let mut nav_cfg = root_nav
            .navigator
            .as_deref()
            .cloned()
            .unwrap_or_else(NavigatorConfig::default);
        let eff = store.effective(Some(&nav_cfg));
        let spent_usd = tree_spent_usd(&chats, &root_id);

        let target_lock = store.board_lock(&p.chat_id);
        let root_lock = (root_id != p.chat_id).then(|| store.board_lock(&root_id));
        let (target_updated, root_updated) = {
            // Acquire locks in deterministic ID order to prevent lock-order inversion.
            let (first_lock, second_lock) = match &root_lock {
                Some(rl) if root_id < p.chat_id => (rl, Some(&target_lock)),
                Some(rl) => (&target_lock, Some(rl)),
                None => (&target_lock, None),
            };
            let _g1 = first_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _g2 = second_lock.map(|l| {
                l.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            });

            let mut target_board = self
                .doc_host
                .mission_board(&p.chat_id)
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            let mut root_board = if root_id != p.chat_id {
                self.doc_host
                    .mission_board(&root_id)
                    .map_err(|e| RpcError::Failed(e.to_string()))?
            } else {
                None
            };

            let (target_changed, root_changed) = apply_continue_adjustments_to_tree(
                &mut nav_cfg,
                &eff,
                target_board.as_mut(),
                root_board.as_mut(),
                spent_usd,
                &p,
            );

            self.workspace
                .set_chat_navigator(&root_id, ChatKind::Navigator, Some(&nav_cfg))
                .map_err(|e| RpcError::Failed(e.to_string()))?;

            if target_changed
                && let Some(board) = target_board.as_ref()
            {
                self.doc_host
                    .set_mission_board(&p.chat_id, board)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
            }
            if root_changed
                && let Some(board) = root_board.as_ref()
            {
                self.doc_host
                    .set_mission_board(&root_id, board)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
            }
            (target_changed, root_changed)
        };
        if target_updated {
            store.notify_mission_changed(&p.chat_id);
        }
        if root_updated {
            store.notify_mission_changed(&root_id);
        }
        self.sessions.delegations().nudge();

        let note = p
            .note
            .unwrap_or_else(|| "User approved continuing the Navigator mission past the guardrail pause. Resume remaining work.".into());
        let msg_id = format!("nav-continue-{}", uuid::Uuid::new_v4());
        let wake_res = self.doc_host.deliver_wake(&p.chat_id, &msg_id, &note).await;
        match interpret_continue_wake_result(wake_res, self.sessions.turn_in_flight(&p.chat_id))? {
            ContinueWakeOutcome::Woken => Ok(json!({
                "ok": true,
                "woken": true,
                "rootChatId": root_id,
                "navigator": nav_cfg,
            })),
            ContinueWakeOutcome::QueueWhileRunning => {
                self.doc_host
                    .queue_message_with_behavior(&p.chat_id, &note, Vec::new(), true)
                    .map_err(|e| {
                        RpcError::Failed(format!(
                            "Navigator guardrails updated, but failed to queue wake while turn is in flight: {e}"
                        ))
                    })?;
                Ok(json!({
                    "ok": true,
                    "woken": false,
                    "queued": true,
                    "rootChatId": root_id,
                    "navigator": nav_cfg,
                }))
            }
        }
    }

    async fn restore_mission_worktree(
        &self,
        p: RestoreMissionWorktreeParams,
    ) -> Result<Value, RpcError> {
        let board = self
            .doc_host
            .mission_board(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("No Mission Board recorded for this chat".into()))?;
        let task_snapshot = board
            .task(&p.task_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
        let wt_path = task_snapshot
            .worktree_path
            .as_deref()
            .ok_or_else(|| RpcError::Failed("Task has no recorded worktree path".into()))?;
        let restored = self
            .repos
            .storage()
            .restore_ephemeral(Path::new(wt_path))
            .await
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let restored_str = restored.to_string_lossy().to_string();
        self.update_mission_board_atomic(&p.chat_id, |latest| {
            let task = latest
                .task_mut(&p.task_id)
                .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
            task.worktree_path = Some(restored_str.clone());
            task.worktree_hibernated = false;
            task.updated_at = Utc::now();
            Ok(())
        })?;
        Ok(json!({
            "ok": true,
            "path": restored_str,
        }))
    }
}

fn ensure_fresh_review(
    task: &MissionTask,
    head_sha: &str,
    require_cross_harness: bool,
) -> Result<(), RpcError> {
    let Some(review) = &task.review else {
        return Err(RpcError::Failed(format!(
            "Reviewer gate is enabled: task '{}' needs an Approved Reviewer verdict on HEAD ({}) before landing.",
            task.id,
            &head_sha[..head_sha.len().min(7)]
        )));
    };
    if review.verdict != ReviewVerdict::Approved {
        return Err(RpcError::Failed(format!(
            "Task '{}' reviewer verdict is {:?}; address review feedback before landing.",
            task.id, review.verdict
        )));
    }
    if require_cross_harness
        && let Some(impl_harness) = task.harness
        && review.harness == impl_harness
    {
        return Err(RpcError::Failed(format!(
            "Cross-harness review is required for task '{}': implemented by {} and must be approved by a different harness before landing.",
            task.id,
            impl_harness.as_str(),
        )));
    }
    if !head_sha.is_empty() && !review.commit_sha.is_empty() && review.commit_sha != head_sha {
        return Err(RpcError::Failed(format!(
            "Reviewer approval for task '{}' is stale (approved {}, current HEAD {}). Re-run Reviewer on the latest commit before landing.",
            task.id,
            &review.commit_sha[..review.commit_sha.len().min(7)],
            &head_sha[..head_sha.len().min(7)],
        )));
    }
    Ok(())
}

#[cfg(test)]
mod registration_tests {
    use super::*;
    use zeron_proto::{CrewRoleSpec, HarnessId, ReviewRecord};

    fn config(sandbox: SandboxLevel) -> ChatConfig {
        serde_json::from_value(json!({"harness":"codex", "sandbox":sandbox})).unwrap()
    }

    #[test]
    fn scout_and_reviewer_registrations_require_read_only_sandbox() {
        let preset = NavigatorSettings::default().resolve_preset(None);
        let tasks = [MissionTask {
            role: MissionRole::Scout,
            worker_chat_id: Some("scout".into()),
            reviewer_chat_id: Some("reviewer".into()),
            ..Default::default()
        }];
        for id in ["scout", "reviewer"] {
            for cfg in [
                None,
                Some(config(SandboxLevel::WorkspaceWrite)),
                Some(config(SandboxLevel::DangerFullAccess)),
            ] {
                let err =
                    check_worker_registration(&preset, &tasks, &[], id, cfg.as_ref()).unwrap_err();
                assert!(err.contains(id) && err.contains("read-only"));
            }
            assert!(
                check_worker_registration(
                    &preset,
                    &tasks,
                    &[],
                    id,
                    Some(&config(SandboxLevel::ReadOnly))
                )
                .is_ok()
            );
        }
    }

    #[test]
    fn unbound_open_delegation_consumes_implementer_slot_only_when_writable() {
        let mut preset = NavigatorSettings::default().resolve_preset(None);
        preset
            .roles
            .iter_mut()
            .find(|r| r.role == "implementer")
            .unwrap()
            .max_threads = Some(1);
        let write_cfg = config(SandboxLevel::WorkspaceWrite);
        let ro_cfg = config(SandboxLevel::ReadOnly);
        let tasks = [MissionTask {
            id: "t1".into(),
            worker_chat_id: Some("new".into()),
            reviewer_chat_id: Some("reviewer".into()),
            ..Default::default()
        }];
        assert!(
            check_worker_registration(
                &preset,
                &tasks,
                &[("reviewer", Some(&ro_cfg))],
                "new",
                Some(&write_cfg),
            )
            .is_ok()
        );
        // Unbound read-only worker must NOT consume an implementer slot.
        assert!(
            check_worker_registration(
                &preset,
                &tasks,
                &[("unbound-ro", Some(&ro_cfg))],
                "new",
                Some(&write_cfg),
            )
            .is_ok()
        );
        // Registering an unbound read-only worker is not blocked by implementer maxThreads=1.
        assert!(
            check_worker_registration(
                &preset,
                &tasks,
                &[("new", Some(&write_cfg))],
                "unbound-ro",
                Some(&ro_cfg),
            )
            .is_ok()
        );
        // Unbound writable (or unknown-config) worker still consumes an implementer slot.
        assert!(
            check_worker_registration(
                &preset,
                &tasks,
                &[("unbound", None)],
                "new",
                Some(&write_cfg),
            )
            .unwrap_err()
            .contains("maxThreads=1")
        );
    }

    #[test]
    fn custom_role_enforces_enabled_and_max_threads() {
        let mut preset = NavigatorSettings::default().resolve_preset(None);
        preset.roles.push(CrewRoleSpec {
            enabled: true,
            max_threads: Some(1),
            worker_access: None,
            role: "ui-and-visual-specialist".into(),
            description: "UI specialist".into(),
            preferred: Vec::new(),
            default_isolation: zeron_proto::TaskIsolation::Auto,
        });
        let cfg = config(SandboxLevel::WorkspaceWrite);
        let tasks = [
            MissionTask {
                id: "ui-1".into(),
                role: MissionRole::Custom,
                role_name: Some("ui-and-visual-specialist".into()),
                worker_chat_id: Some("w-ui-1".into()),
                ..Default::default()
            },
            MissionTask {
                id: "ui-2".into(),
                role: MissionRole::Custom,
                role_name: Some("ui-and-visual-specialist".into()),
                worker_chat_id: Some("w-ui-2".into()),
                ..Default::default()
            },
            MissionTask {
                id: "impl-1".into(),
                role: MissionRole::Implementer,
                worker_chat_id: Some("w-impl-1".into()),
                ..Default::default()
            },
        ];
        // Active implementer does not block ui-and-visual-specialist.
        assert!(
            check_worker_registration(
                &preset,
                &tasks,
                &[("w-impl-1", Some(&cfg))],
                "w-ui-2",
                Some(&cfg),
            )
            .is_ok()
        );
        // Active ui-and-visual-specialist hits maxThreads=1 for the second one.
        let err = check_worker_registration(
            &preset,
            &tasks,
            &[("w-ui-1", Some(&cfg))],
            "w-ui-2",
            Some(&cfg),
        )
        .unwrap_err();
        assert!(err.contains("ui-and-visual-specialist") && err.contains("maxThreads=1"));

        // Disabling the custom role rejects registration.
        preset
            .roles
            .iter_mut()
            .find(|r| r.role == "ui-and-visual-specialist")
            .unwrap()
            .enabled = false;
        let err =
            check_worker_registration(&preset, &tasks, &[], "w-ui-1", Some(&cfg)).unwrap_err();
        assert!(err.contains("ui-and-visual-specialist") && err.contains("disabled"));
    }

    #[test]
    fn continue_navigator_never_enables_budget_when_off_and_clamps_extras() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-cont-test-{}", uuid::Uuid::new_v4())),
        );
        let mut nav_cfg = NavigatorConfig::default();
        let eff = store.effective(Some(&nav_cfg));
        assert_eq!(eff.soft_budget_usd, None);

        let mut board = MissionBoard {
            mission_id: "m1".into(),
            status: MissionStatus::PausedGuardrail,
            pause_reason: Some(MissionPauseReason::ConcurrencyCap { limit: 4 }),
            tasks: vec![
                MissionTask {
                    id: "landed".into(),
                    status: MissionTaskStatus::Landed,
                    attempts: 1,
                    max_attempts: 2,
                    ..Default::default()
                },
                MissionTask {
                    id: "active".into(),
                    status: MissionTaskStatus::FixRequested,
                    attempts: 2,
                    max_attempts: 2,
                    ..Default::default()
                },
                MissionTask {
                    id: "inherited".into(),
                    status: MissionTaskStatus::Planned,
                    attempts: 0,
                    max_attempts: 0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let params = ContinueNavigatorParams {
            chat_id: "nav".into(),
            extra_retries: Some(2),
            extra_budget_usd: Some(5.0),
            extra_concurrency: Some(20),
            extra_depth: Some(5),
            note: None,
        };
        apply_continue_adjustments(&mut nav_cfg, &eff, Some(&mut board), 3.0, &params);

        // Budget was OFF -> MUST stay None!
        assert_eq!(nav_cfg.soft_budget_usd, None);
        // Extras clamped properly.
        assert_eq!(nav_cfg.max_retries_per_task, Some(5));
        assert_eq!(nav_cfg.max_concurrent_workers, Some(12));
        assert_eq!(nav_cfg.max_depth, Some(3));
        assert_eq!(board.status, MissionStatus::Active);
        assert_eq!(board.pause_reason, None);
        // Only non-terminal task with explicit max_attempts was bumped; landed and inherited untouched.
        assert_eq!(board.task("landed").unwrap().max_attempts, 2);
        assert_eq!(board.task("active").unwrap().max_attempts, 4);
        assert_eq!(board.task("inherited").unwrap().max_attempts, 0);

        // When soft budget IS enabled, raise from max(cur, spent, pause_spent) + extra.
        let mut budgeted_cfg = NavigatorConfig {
            soft_budget_usd: Some(10.0),
            ..Default::default()
        };
        let eff_budget = store.effective(Some(&budgeted_cfg));
        let mut budget_board = MissionBoard {
            mission_id: "m2".into(),
            status: MissionStatus::PausedGuardrail,
            pause_reason: Some(MissionPauseReason::SoftBudget {
                spent_usd: 11.5,
                cap_usd: 10.0,
            }),
            ..Default::default()
        };
        let budget_params = ContinueNavigatorParams {
            chat_id: "nav".into(),
            extra_retries: None,
            extra_budget_usd: Some(5.0),
            extra_concurrency: None,
            extra_depth: None,
            note: None,
        };
        apply_continue_adjustments(
            &mut budgeted_cfg,
            &eff_budget,
            Some(&mut budget_board),
            12.25,
            &budget_params,
        );
        assert_eq!(budgeted_cfg.soft_budget_usd, Some(17.25));
        assert_eq!(budgeted_cfg.max_retries_per_task, None);
        assert_eq!(budgeted_cfg.max_concurrent_workers, None);
        assert_eq!(budgeted_cfg.max_depth, None);
    }

    #[test]
    fn ensure_fresh_review_honors_cross_harness_flag() {
        let task = MissionTask {
            id: "t1".into(),
            harness: Some(HarnessId::Codex),
            review: Some(ReviewRecord {
                reviewer_chat_id: "rev-1".into(),
                harness: HarnessId::Codex,
                commit_sha: "abc1234".into(),
                verdict: ReviewVerdict::Approved,
                summary: None,
                reviewed_at: Utc::now(),
            }),
            ..Default::default()
        };
        // Same harness rejected when cross-harness is required.
        assert!(ensure_fresh_review(&task, "abc1234", true).is_err());
        // Same harness allowed when cross-harness is disabled.
        assert!(ensure_fresh_review(&task, "abc1234", false).is_ok());

        let mut cross_task = task.clone();
        cross_task.review.as_mut().unwrap().harness = HarnessId::ClaudeCode;
        assert!(ensure_fresh_review(&cross_task, "abc1234", true).is_ok());
    }

    #[test]
    fn nested_sub_navigator_inherits_root_crew_and_access() {
        let now = Utc::now();
        let root_nav = Chat {
            id: "root-nav".into(),
            device_id: "d1".into(),
            title: None,
            archived: false,
            cwd: None,
            branch: None,
            checkout_id: None,
            source_context: None,
            config: Some(serde_json::from_value(json!({"harness":"codex","sandbox":"read-only","access":"full-access"})).unwrap()),
            last_message_preview: None,
            last_message_at: None,
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            room_gen: None,
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
            api_usage: None,
            kind: ChatKind::Navigator,
            navigator: Some(Box::new(NavigatorConfig {
                crew_preset_id: Some("cross-review".into()),
                max_depth: Some(3),
                soft_budget_usd: Some(25.0),
                ..Default::default()
            })),
        };
        let sub_nav = Chat {
            id: "sub-nav".into(),
            parent_chat_id: Some("root-nav".into()),
            config: Some(serde_json::from_value(json!({"harness":"claude-code","sandbox":"read-only","access":"supervised"})).unwrap()),
            navigator: None,
            ..root_nav.clone()
        };
        let chats = vec![root_nav, sub_nav];
        let (nav_cfg, access) = resolve_crew_context(&chats, Some("sub-nav"));
        assert_eq!(access, AccessMode::FullAccess);
        let nav_cfg = nav_cfg.expect("inherits root navigator config");
        assert_eq!(nav_cfg.crew_preset_id.as_deref(), Some("cross-review"));
        assert_eq!(nav_cfg.max_depth, Some(3));
        assert_eq!(nav_cfg.soft_budget_usd, Some(25.0));
    }

    #[test]
    fn failed_board_read_is_never_treated_as_unreferenced_for_worktree_reclaim() {
        let unrelated_board = MissionBoard {
            mission_id: "m1".into(),
            tasks: vec![MissionTask {
                id: "t1".into(),
                worktree_id: Some("wt-other".into()),
                worktree_path: Some("/tmp/other".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(boards_confirm_worktree_unreferenced(
            [Ok::<_, &str>(Some(unrelated_board.clone())), Ok(None)],
            "wt-new",
            "/tmp/new"
        ));
        // Any Err(_) MUST return false so failed reads never trigger deletion.
        assert!(!boards_confirm_worktree_unreferenced(
            [Ok(Some(unrelated_board.clone())), Err("doc read error")],
            "wt-new",
            "/tmp/new"
        ));
        // Referenced by worktree_id or worktree_path MUST return false.
        assert!(!boards_confirm_worktree_unreferenced(
            [Ok::<_, &str>(Some(unrelated_board.clone()))],
            "wt-other",
            "/tmp/new"
        ));
        assert!(!boards_confirm_worktree_unreferenced(
            [Ok::<_, &str>(Some(unrelated_board))],
            "wt-new",
            "/tmp/other"
        ));
    }

    #[test]
    fn steering_in_flight_worker_skips_retry_limit_while_queued_and_idle_enforce_it() {
        let impl_binding = RegisteredBinding {
            task_id: "t1".into(),
            role: MissionRole::Implementer,
        };
        let reviewer_binding = RegisteredBinding {
            task_id: "t1".into(),
            role: MissionRole::Reviewer,
        };
        // Steering an already-running in-flight worker does NOT re-trigger RetryLimit.
        assert_eq!(should_check_retry_limit(Some(&impl_binding), true, true), None);
        // Queueing a new turn while in-flight DOES enforce RetryLimit.
        assert_eq!(
            should_check_retry_limit(Some(&impl_binding), false, true),
            Some("t1")
        );
        // Passing steer=true to an idle worker (not in-flight) STILL enforces RetryLimit.
        assert_eq!(
            should_check_retry_limit(Some(&impl_binding), true, false),
            Some("t1")
        );
        // Normal new attempt on idle worker enforces RetryLimit.
        assert_eq!(
            should_check_retry_limit(Some(&impl_binding), false, false),
            Some("t1")
        );
        // Reviewer dispatches never trigger implementer RetryLimit.
        assert_eq!(
            should_check_retry_limit(Some(&reviewer_binding), false, false),
            None
        );
    }

    #[test]
    fn nested_continue_navigator_lifts_root_limits_uses_tree_spend_and_checks_wake() {
        let store = NavigatorStore::open(
            &std::env::temp_dir().join(format!("cielon-nested-cont-{}", uuid::Uuid::new_v4())),
        );
        let now = Utc::now();
        let make_chat = |id: &str, parent: Option<&str>, kind: ChatKind, usd: f64, nav: Option<NavigatorConfig>| Chat {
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
                    "codex".into(),
                    zeron_proto::ApiUsage {
                        cost_nanos: (usd * 1_000_000_000.0) as u64,
                        ..Default::default()
                    },
                );
                u
            })),
            kind,
            navigator: nav.map(Box::new),
        };
        let root_cfg = NavigatorConfig {
            soft_budget_usd: Some(10.0),
            max_retries_per_task: Some(2),
            max_concurrent_workers: Some(2),
            max_depth: Some(2),
            ..Default::default()
        };
        let chats = vec![
            make_chat("root-nav", None, ChatKind::Navigator, 4.0, Some(root_cfg)),
            make_chat("sub-nav-a", Some("root-nav"), ChatKind::Navigator, 3.0, None),
            make_chat("sub-nav-b", Some("root-nav"), ChatKind::Navigator, 5.0, None),
        ];
        let root = root_navigator_chat(&chats, "sub-nav-a").expect("resolves root");
        assert_eq!(root.id, "root-nav");
        let spent_usd = tree_spent_usd(&chats, &root.id);
        assert!((spent_usd - 12.0).abs() < 1e-6);

        let mut nav_cfg = root.navigator.as_deref().cloned().unwrap();
        let eff = store.effective(Some(&nav_cfg));
        let mut sub_board = MissionBoard {
            mission_id: "m-sub".into(),
            status: MissionStatus::PausedGuardrail,
            pause_reason: Some(MissionPauseReason::SoftBudget {
                spent_usd: 12.0,
                cap_usd: 10.0,
            }),
            ..Default::default()
        };
        let mut root_board = MissionBoard {
            mission_id: "m-root".into(),
            status: MissionStatus::PausedGuardrail,
            pause_reason: Some(MissionPauseReason::SoftBudget {
                spent_usd: 12.0,
                cap_usd: 10.0,
            }),
            ..Default::default()
        };
        let params = ContinueNavigatorParams {
            chat_id: "sub-nav-a".into(),
            extra_retries: Some(1),
            extra_budget_usd: Some(5.0),
            extra_concurrency: Some(2),
            extra_depth: Some(1),
            note: None,
        };
        let (sub_changed, root_changed) = apply_continue_adjustments_to_tree(
            &mut nav_cfg,
            &eff,
            Some(&mut sub_board),
            Some(&mut root_board),
            spent_usd,
            &params,
        );
        assert!(sub_changed && root_changed);
        // Root config is updated using tree-wide spend ($12 + $5 = $17, NOT subtree $3 + $5).
        assert_eq!(nav_cfg.soft_budget_usd, Some(17.0));
        assert_eq!(nav_cfg.max_retries_per_task, Some(3));
        assert_eq!(nav_cfg.max_concurrent_workers, Some(4));
        assert_eq!(nav_cfg.max_depth, Some(3));
        // Both target and root paused boards are cleared.
        assert_eq!(sub_board.status, MissionStatus::Active);
        assert_eq!(sub_board.pause_reason, None);
        assert_eq!(root_board.status, MissionStatus::Active);
        assert_eq!(root_board.pause_reason, None);

        // Wake delivery result is strictly checked — never pretends success on failure.
        assert_eq!(
            interpret_continue_wake_result(Ok(true), false).unwrap(),
            ContinueWakeOutcome::Woken
        );
        assert_eq!(
            interpret_continue_wake_result(Ok(false), true).unwrap(),
            ContinueWakeOutcome::QueueWhileRunning
        );
        assert!(interpret_continue_wake_result(Ok(false), false).is_err());
        assert!(
            interpret_continue_wake_result(
                Err(crate::EngineError::Other("host disconnected".into())),
                false
            )
            .is_err()
        );
    }

    #[test]
    fn unknown_role_rejected_and_tree_wide_role_max_threads_counted_across_sibling_boards() {
        let mut preset = NavigatorSettings::default().resolve_preset(None);
        preset.roles.push(CrewRoleSpec {
            enabled: true,
            max_threads: Some(1),
            worker_access: None,
            role: "ui-specialist".into(),
            description: "UI specialist".into(),
            preferred: Vec::new(),
            default_isolation: zeron_proto::TaskIsolation::Worktree,
        });
        preset
            .roles
            .iter_mut()
            .find(|r| r.role == "reviewer")
            .unwrap()
            .max_threads = Some(1);

        let write_cfg = config(SandboxLevel::WorkspaceWrite);
        let ro_cfg = config(SandboxLevel::ReadOnly);

        // Unknown misspelled role slug on a task MUST be rejected by engine registration.
        let typo_tasks = [MissionTask {
            id: "typo".into(),
            role: MissionRole::Custom,
            role_name: Some("reveiwer".into()),
            worker_chat_id: Some("w-typo".into()),
            ..Default::default()
        }];
        let err = check_worker_registration(
            &preset,
            &typo_tasks,
            &[],
            "w-typo",
            Some(&write_cfg),
        )
        .unwrap_err();
        assert!(err.contains("Unknown role") && err.contains("reveiwer"));

        // Sibling sub-Navigator boards combined across the tree prevent undercounting
        // custom role and reviewer maxThreads.
        let now = Utc::now();
        let nav_chat = |id: &str, parent: Option<&str>| Chat {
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
            api_usage: None,
            kind: ChatKind::Navigator,
            navigator: None,
        };
        let chats = vec![
            nav_chat("root", None),
            nav_chat("sub-a", Some("root")),
            nav_chat("sub-b", Some("root")),
        ];
        assert_eq!(
            navigator_tree_chat_ids(&chats, "root"),
            vec!["root", "sub-a", "sub-b"]
        );

        let sub_a_tasks = vec![MissionTask {
            id: "ui-a".into(),
            role: MissionRole::Custom,
            role_name: Some("ui-specialist".into()),
            worker_chat_id: Some("w-ui-a".into()),
            reviewer_chat_id: Some("rev-a".into()),
            ..Default::default()
        }];
        let sub_b_tasks = vec![MissionTask {
            id: "ui-b".into(),
            role: MissionRole::Custom,
            role_name: Some("ui-specialist".into()),
            worker_chat_id: Some("w-ui-b".into()),
            reviewer_chat_id: Some("rev-b".into()),
            ..Default::default()
        }];
        let mut tree_tasks = sub_b_tasks;
        tree_tasks.extend(sub_a_tasks);

        // Open ui-specialist on sub-a blocks second ui-specialist on sub-b.
        let err = check_worker_registration(
            &preset,
            &tree_tasks,
            &[("w-ui-a", Some(&write_cfg))],
            "w-ui-b",
            Some(&write_cfg),
        )
        .unwrap_err();
        assert!(err.contains("ui-specialist") && err.contains("maxThreads=1"));

        // Open reviewer on sub-a blocks second reviewer on sub-b.
        let err = check_worker_registration(
            &preset,
            &tree_tasks,
            &[("rev-a", Some(&ro_cfg))],
            "rev-b",
            Some(&ro_cfg),
        )
        .unwrap_err();
        assert!(err.contains("reviewer") && err.contains("maxThreads=1"));
    }

    #[test]
    fn navigator_cwd_guard_blocks_exact_and_symlinked_checkout() {
        let base = std::env::temp_dir().join(format!("cielon-cwd-guard-{}", uuid::Uuid::new_v4()));
        let main_dir = base.join("main");
        let wt_dir = base.join("wt-1");
        std::fs::create_dir_all(&main_dir).unwrap();
        std::fs::create_dir_all(&wt_dir).unwrap();
        #[cfg(unix)]
        {
            let link = base.join("main-link");
            std::os::unix::fs::symlink(&main_dir, &link).unwrap();
            assert!(path_matches_navigator_cwd(
                &link,
                &[main_dir.to_str().unwrap()]
            ));
        }
        assert!(path_matches_navigator_cwd(
            &main_dir,
            &[main_dir.to_str().unwrap()]
        ));
        assert!(!path_matches_navigator_cwd(
            &wt_dir,
            &[main_dir.to_str().unwrap()]
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn navigator_cwd_guard_blocks_enclosing_checkout_subdirs_git_toplevel_storage_and_fails_closed() {
        let base_raw = std::env::temp_dir().join(format!(
            "cielon-cwd-containment-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&base_raw).unwrap();
        let base = base_raw.canonicalize().unwrap();
        let repo_dir = base.join("repo");
        let repo_sub_a = repo_dir.join("src");
        let repo_sub_b = repo_dir.join("tests");
        let wt_dir = base.join("wt-1");
        let wt_sub = wt_dir.join("src/nested");
        let storage_root = base.join("data");
        std::fs::create_dir_all(&repo_sub_a).unwrap();
        std::fs::create_dir_all(&repo_sub_b).unwrap();
        std::fs::create_dir_all(&storage_root).unwrap();

        let run_git = |dir: &Path, args: &[&str]| {
            let status = Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("git runs");
            assert!(
                status.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&status.stderr)
            );
        };
        run_git(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_sub_a.join("lib.rs"), "pub fn a() {}\n").unwrap();
        run_git(&repo_dir, &["add", "."]);
        run_git(&repo_dir, &["commit", "-m", "init"]);
        run_git(
            &repo_dir,
            &["worktree", "add", "-b", "wt-branch", wt_dir.to_str().unwrap()],
        );
        std::fs::create_dir_all(&wt_sub).unwrap();

        let storage = crate::worktree_storage::Storage::new(&storage_root, "dev-test");
        let wt_id = storage
            .register_ephemeral(&repo_dir, &wt_dir, "wt-branch", "refs/heads/main")
            .await
            .unwrap();
        assert!(!wt_id.is_empty());

        // 1. Navigator running in `/wt/src/nested` MUST protect its enclosing managed checkout `/wt`!
        assert!(path_matches_navigator_cwd_with_storage(
            &wt_dir,
            &[wt_sub.to_str().unwrap()],
            Some(&storage),
        ));
        // Reverse containment: Navigator in `/wt` protects `/wt/src/nested`.
        assert!(path_matches_navigator_cwd_with_storage(
            &wt_sub,
            &[wt_dir.to_str().unwrap()],
            Some(&storage),
        ));
        // 2. Sibling subdirectories of the SAME Git checkout share the same toplevel -> blocked!
        assert!(path_matches_navigator_cwd_with_storage(
            &repo_sub_b,
            &[repo_sub_a.to_str().unwrap()],
            Some(&storage),
        ));
        // 3. Separate linked Git worktree (`wt_dir`) vs main repo subdir (`repo_sub_a`) -> allowed!
        assert!(!path_matches_navigator_cwd_with_storage(
            &wt_dir,
            &[repo_sub_a.to_str().unwrap()],
            Some(&storage),
        ));
        // 4. Fail-closed: empty/blank/non-existent nav_cwd or candidate MUST return `true` (refuse to hibernate).
        let missing = base.join("does-not-exist");
        assert!(path_matches_navigator_cwd_with_storage(
            &wt_dir,
            &[],
            Some(&storage),
        ));
        assert!(path_matches_navigator_cwd_with_storage(
            &wt_dir,
            &[""],
            Some(&storage),
        ));
        assert!(path_matches_navigator_cwd_with_storage(
            &wt_dir,
            &["   "],
            Some(&storage),
        ));
        assert!(path_matches_navigator_cwd_with_storage(
            &wt_dir,
            &["", repo_dir.to_str().unwrap()],
            Some(&storage),
        ));
        assert!(path_matches_navigator_cwd_with_storage(
            &wt_dir,
            &[missing.to_str().unwrap()],
            Some(&storage),
        ));
        assert!(path_matches_navigator_cwd_with_storage(
            &missing,
            &[repo_dir.to_str().unwrap()],
            Some(&storage),
        ));

        // 5. Nested linked Git worktree inside parent repo (`/repo/.worktrees/nested-wt`):
        //    In-place landing check (`same_git_checkout`) compares exact Git worktree top-levels,
        //    so a nested worktree is NOT treated as same checkout (MUST be merged, NOT landed in-place!).
        let nested_wt = repo_dir.join(".worktrees/nested-wt");
        let nested_wt_sub = nested_wt.join("src");
        run_git(
            &repo_dir,
            &[
                "worktree",
                "add",
                "-b",
                "nested-wt-branch",
                nested_wt.to_str().unwrap(),
            ],
        );
        std::fs::create_dir_all(&nested_wt_sub).unwrap();
        assert!(!same_git_checkout(&nested_wt, &repo_dir));
        assert!(!same_git_checkout(&nested_wt_sub, &repo_dir));
        assert!(same_git_checkout(&nested_wt_sub, &nested_wt));
        assert!(same_git_checkout(&repo_sub_a, &repo_dir));
        assert!(!same_git_checkout(&wt_dir, &repo_dir));
        assert!(!same_git_checkout(&missing, &repo_dir));

        // 6. `collect_protected_navigator_cwds` fails closed when cwd or ancestry is missing/blank.
        let now = Utc::now();
        let make_nav = |id: &str, parent: Option<&str>, cwd: Option<&str>| Chat {
            id: id.into(),
            device_id: "d1".into(),
            title: None,
            archived: false,
            cwd: cwd.map(str::to_owned),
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
            api_usage: None,
            kind: ChatKind::Navigator,
            navigator: None,
        };
        let repo_str = repo_dir.to_str().unwrap();
        let wt_str = wt_dir.to_str().unwrap();
        let chats_missing_root_cwd = vec![
            make_nav("root-nav", None, None),
            make_nav("sub-nav", Some("root-nav"), Some(wt_str)),
        ];
        assert!(collect_protected_navigator_cwds(&chats_missing_root_cwd, "root-nav", None).is_none());
        assert!(collect_protected_navigator_cwds(&chats_missing_root_cwd, "root-nav", Some("   ")).is_none());
        assert!(collect_protected_navigator_cwds(&chats_missing_root_cwd, "sub-nav", Some(wt_str)).is_none());
        assert!(collect_protected_navigator_cwds(&[], "root-nav", Some(repo_str)).is_none());

        let chats_valid = vec![
            make_nav("root-nav", None, Some(repo_str)),
            make_nav("sub-nav", Some("root-nav"), Some(wt_str)),
        ];
        assert_eq!(
            collect_protected_navigator_cwds(&chats_valid, "sub-nav", Some(wt_str)),
            Some(vec![wt_str, repo_str])
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn collect_protected_navigator_cwds_walks_full_ancestor_chain_and_fails_closed() {
        let now = Utc::now();
        let make_chat = |id: &str, parent: Option<&str>, cwd: Option<&str>, kind: ChatKind| Chat {
            id: id.into(),
            device_id: "d1".into(),
            title: None,
            archived: false,
            cwd: cwd.map(str::to_owned),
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
            api_usage: None,
            kind,
            navigator: None,
        };

        // 3-level Navigator hierarchy: root -> mid -> leaf -> worker.
        let chats_3level = vec![
            make_chat("root", None, Some("/repo/root"), ChatKind::Navigator),
            make_chat("mid", Some("root"), Some("/repo/mid"), ChatKind::Navigator),
            make_chat("leaf", Some("mid"), Some("/repo/leaf"), ChatKind::Navigator),
            make_chat("worker", Some("leaf"), Some("/repo/wt-1"), ChatKind::Standard),
        ];
        // Leaf Navigator collects itself, mid, AND root.
        assert_eq!(
            collect_protected_navigator_cwds(&chats_3level, "leaf", Some("/repo/leaf")),
            Some(vec!["/repo/leaf", "/repo/mid", "/repo/root"])
        );
        // Non-navigator worker child collects ALL Navigator ancestors (leaf, mid, root) without its own cwd.
        assert_eq!(
            collect_protected_navigator_cwds(&chats_3level, "worker", None),
            Some(vec!["/repo/leaf", "/repo/mid", "/repo/root"])
        );

        // Missing middle ancestor in parent_chat_id chain -> fail CLOSED (None).
        let chats_missing_mid = vec![
            make_chat("root", None, Some("/repo/root"), ChatKind::Navigator),
            make_chat("leaf", Some("mid"), Some("/repo/leaf"), ChatKind::Navigator),
            make_chat("worker", Some("leaf"), Some("/repo/wt-1"), ChatKind::Standard),
        ];
        assert!(collect_protected_navigator_cwds(&chats_missing_mid, "leaf", Some("/repo/leaf")).is_none());
        assert!(collect_protected_navigator_cwds(&chats_missing_mid, "worker", None).is_none());

        // Middle Navigator ancestor with missing or blank cwd -> fail CLOSED (None).
        let chats_mid_missing_cwd = vec![
            make_chat("root", None, Some("/repo/root"), ChatKind::Navigator),
            make_chat("mid", Some("root"), None, ChatKind::Navigator),
            make_chat("leaf", Some("mid"), Some("/repo/leaf"), ChatKind::Navigator),
        ];
        assert!(collect_protected_navigator_cwds(&chats_mid_missing_cwd, "leaf", Some("/repo/leaf")).is_none());

        let chats_mid_blank_cwd = vec![
            make_chat("root", None, Some("/repo/root"), ChatKind::Navigator),
            make_chat("mid", Some("root"), Some("   "), ChatKind::Navigator),
            make_chat("leaf", Some("mid"), Some("/repo/leaf"), ChatKind::Navigator),
        ];
        assert!(collect_protected_navigator_cwds(&chats_mid_blank_cwd, "leaf", Some("/repo/leaf")).is_none());

        // Cycle in parent_chat_id chain -> fail CLOSED (None).
        let chats_cycle = vec![
            make_chat("a", Some("b"), Some("/repo/a"), ChatKind::Navigator),
            make_chat("b", Some("a"), Some("/repo/b"), ChatKind::Navigator),
        ];
        assert!(collect_protected_navigator_cwds(&chats_cycle, "a", Some("/repo/a")).is_none());

        // Non-navigator chat with no Navigator ancestor -> fail CLOSED (None).
        let chats_no_nav = vec![make_chat(
            "plain",
            None,
            Some("/repo/plain"),
            ChatKind::Standard,
        )];
        assert!(collect_protected_navigator_cwds(&chats_no_nav, "plain", None).is_none());
    }

    #[test]
    fn resolve_local_landing_source_is_strict_without_in_place_fallback() {
        let base = std::env::temp_dir().join(format!(
            "zeron-land-strict-test-{}",
            uuid::Uuid::new_v4()
        ));
        let repo_dir = base.join("repo");
        let repo_sub = repo_dir.join("sub");
        let wt_dir = base.join("linked-wt");
        let nested_wt = repo_dir.join(".worktrees/nested-wt");
        std::fs::create_dir_all(&repo_sub).unwrap();

        let run_git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_sub.join("lib.rs"), "pub fn x() {}\n").unwrap();
        run_git(&repo_dir, &["add", "."]);
        run_git(&repo_dir, &["commit", "-m", "init"]);
        run_git(
            &repo_dir,
            &["worktree", "add", "-b", "wt-1", wt_dir.to_str().unwrap()],
        );
        run_git(
            &repo_dir,
            &[
                "worktree",
                "add",
                "-b",
                "wt-nested",
                nested_wt.to_str().unwrap(),
            ],
        );

        let missing_wt = base.join("missing-wt");

        // 1. Isolated task (Worktree / branch / worktree_id) with missing path MUST fail.
        for task in [
            MissionTask {
                id: "iso-wt".into(),
                isolation: TaskIsolation::Worktree,
                ..Default::default()
            },
            MissionTask {
                id: "iso-branch".into(),
                branch: Some("feat/x".into()),
                ..Default::default()
            },
            MissionTask {
                id: "iso-wt-id".into(),
                worktree_id: Some("wt-123".into()),
                ..Default::default()
            },
            MissionTask {
                id: "iso-nonexistent".into(),
                isolation: TaskIsolation::Worktree,
                worktree_path: Some(missing_wt.to_string_lossy().into_owned()),
                ..Default::default()
            },
        ] {
            assert!(
                resolve_local_landing_source(&task, &repo_dir, |_| Ok(None)).is_err(),
                "task {} must fail instead of falling back to inPlace",
                task.id
            );
        }

        // 2. Task with worker_chat_id where lookup fails, chat is missing, or worker has no cwd MUST fail.
        let worker_task = MissionTask {
            id: "w-task".into(),
            isolation: TaskIsolation::Shared,
            worker_chat_id: Some("worker-1".into()),
            ..Default::default()
        };
        assert!(
            resolve_local_landing_source(&worker_task, &repo_dir, |_| {
                Err(RpcError::Failed("db read failed".into()))
            })
            .is_err()
        );
        assert!(resolve_local_landing_source(&worker_task, &repo_dir, |_| Ok(None)).is_err());
        assert!(resolve_local_landing_source(&worker_task, &repo_dir, |_| Ok(Some(None))).is_err());
        assert!(
            resolve_local_landing_source(&worker_task, &repo_dir, |_| Ok(Some(Some(
                "   ".into()
            ))))
            .is_err()
        );

        // 3. Worker resolving explicitly to same git checkout (e.g. subdir) -> InPlace.
        assert_eq!(
            resolve_local_landing_source(&worker_task, &repo_dir, |_| Ok(Some(Some(
                repo_sub.to_string_lossy().into_owned()
            ))))
            .unwrap(),
            LocalLandingSource::InPlace
        );

        // 4. Distinct linked worktree and nested worktree -> Worktree (NOT InPlace).
        let wt_str = wt_dir.to_string_lossy().into_owned();
        let nested_str = nested_wt.to_string_lossy().into_owned();
        let wt_task = MissionTask {
            id: "wt-ok".into(),
            isolation: TaskIsolation::Worktree,
            worktree_path: Some(wt_str.clone()),
            ..Default::default()
        };
        assert_eq!(
            resolve_local_landing_source(&wt_task, &repo_dir, |_| Ok(None)).unwrap(),
            LocalLandingSource::Worktree(wt_str)
        );
        let nested_task = MissionTask {
            id: "nested-ok".into(),
            isolation: TaskIsolation::Worktree,
            worktree_path: Some(nested_str.clone()),
            ..Default::default()
        };
        assert_eq!(
            resolve_local_landing_source(&nested_task, &repo_dir, |_| Ok(None)).unwrap(),
            LocalLandingSource::Worktree(nested_str)
        );

        // 5. Read-only / unassigned task with no isolated metadata or worker -> InPlace.
        let unassigned = MissionTask {
            id: "scout-1".into(),
            role: MissionRole::Scout,
            isolation: TaskIsolation::Shared,
            ..Default::default()
        };
        assert_eq!(
            resolve_local_landing_source(&unassigned, &repo_dir, |_| Ok(None)).unwrap(),
            LocalLandingSource::InPlace
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resolve_local_landing_source_forbids_in_place_for_isolated_tasks() {
        let base = std::env::temp_dir().join(format!(
            "zeron-land-isolated-distinct-test-{}",
            uuid::Uuid::new_v4()
        ));
        let repo_dir = base.join("repo");
        let repo_sub = repo_dir.join("src");
        let wt_dir = base.join("linked-wt");
        std::fs::create_dir_all(&repo_sub).unwrap();

        let run_git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_sub.join("lib.rs"), "pub fn y() {}\n").unwrap();
        run_git(&repo_dir, &["add", "."]);
        run_git(&repo_dir, &["commit", "-m", "init"]);
        run_git(
            &repo_dir,
            &["worktree", "add", "-b", "wt-isolated", wt_dir.to_str().unwrap()],
        );

        let repo_str = repo_dir.to_string_lossy().into_owned();
        let repo_sub_str = repo_sub.to_string_lossy().into_owned();
        let wt_str = wt_dir.to_string_lossy().into_owned();

        // Isolated tasks whose worktree_path matches target_cwd (root or subdir) MUST fail.
        for task in [
            MissionTask {
                id: "iso-wt-same".into(),
                isolation: TaskIsolation::Worktree,
                worktree_path: Some(repo_str.clone()),
                ..Default::default()
            },
            MissionTask {
                id: "iso-wt-subdir".into(),
                isolation: TaskIsolation::Worktree,
                worktree_path: Some(repo_sub_str.clone()),
                ..Default::default()
            },
            MissionTask {
                id: "iso-branch-same".into(),
                isolation: TaskIsolation::Shared,
                branch: Some("feat/iso".into()),
                worktree_path: Some(repo_str.clone()),
                ..Default::default()
            },
            MissionTask {
                id: "iso-wtid-same".into(),
                isolation: TaskIsolation::Shared,
                worktree_id: Some("wt-123".into()),
                worktree_path: Some(repo_sub_str.clone()),
                ..Default::default()
            },
        ] {
            let err = resolve_local_landing_source(&task, &repo_dir, |_| Ok(None))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("Navigator target checkout"),
                "task {} must reject InPlace landing: {err}",
                task.id
            );
        }

        // Symlink to target_cwd must also be rejected for isolated tasks.
        #[cfg(unix)]
        {
            let link = base.join("repo-link");
            std::os::unix::fs::symlink(&repo_dir, &link).unwrap();
            let sym_task = MissionTask {
                id: "iso-symlink".into(),
                isolation: TaskIsolation::Worktree,
                worktree_path: Some(link.to_string_lossy().into_owned()),
                ..Default::default()
            };
            let err = resolve_local_landing_source(&sym_task, &repo_dir, |_| Ok(None))
                .unwrap_err()
                .to_string();
            assert!(err.contains("Navigator target checkout"), "{err}");
        }

        // Isolated tasks with missing worktree_path whose worker cwd resolves to target_cwd MUST fail.
        for task in [
            MissionTask {
                id: "iso-worker-wt".into(),
                isolation: TaskIsolation::Worktree,
                worker_chat_id: Some("w-1".into()),
                ..Default::default()
            },
            MissionTask {
                id: "iso-worker-branch".into(),
                isolation: TaskIsolation::Shared,
                branch: Some("feat/iso".into()),
                worker_chat_id: Some("w-1".into()),
                ..Default::default()
            },
            MissionTask {
                id: "iso-worker-wtid".into(),
                isolation: TaskIsolation::Shared,
                worktree_id: Some("wt-123".into()),
                worker_chat_id: Some("w-1".into()),
                ..Default::default()
            },
        ] {
            let err = resolve_local_landing_source(&task, &repo_dir, |_| {
                Ok(Some(Some(repo_sub_str.clone())))
            })
            .unwrap_err()
            .to_string();
            assert!(
                err.contains("Navigator target checkout"),
                "task {} must reject worker cwd matching target_cwd: {err}",
                task.id
            );
        }

        // Isolated task whose worker cwd resolves to a strictly distinct worktree succeeds as Worktree.
        let distinct_via_worker = MissionTask {
            id: "iso-worker-distinct".into(),
            isolation: TaskIsolation::Worktree,
            worker_chat_id: Some("w-1".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_local_landing_source(&distinct_via_worker, &repo_dir, |_| {
                Ok(Some(Some(wt_str.clone())))
            })
            .unwrap(),
            LocalLandingSource::Worktree(wt_str.clone())
        );

        // Non-repository directories, uncanonicalizable paths, and indeterminate targets
        // MUST be rejected for isolated tasks (never accepted via `!same_git_checkout`).
        let non_repo_dir = base.join("plain-non-repo");
        std::fs::create_dir_all(&non_repo_dir).unwrap();
        let non_repo_str = non_repo_dir.to_string_lossy().into_owned();
        let plain_file = non_repo_dir.join("not-a-dir.txt");
        std::fs::write(&plain_file, "hello\n").unwrap();
        let missing_target = base.join("missing-target");

        // 1. Non-repo worktree_path against a valid Git target_cwd -> rejected.
        let non_repo_wt_task = MissionTask {
            id: "iso-non-repo-wt".into(),
            isolation: TaskIsolation::Worktree,
            worktree_path: Some(non_repo_str.clone()),
            ..Default::default()
        };
        let err = resolve_local_landing_source(&non_repo_wt_task, &repo_dir, |_| Ok(None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not a Git repository"), "{err}");

        // 2. Non-repo worker cwd (when worktree_path is unset) -> rejected.
        let non_repo_worker_task = MissionTask {
            id: "iso-non-repo-worker".into(),
            isolation: TaskIsolation::Worktree,
            worker_chat_id: Some("w-non-repo".into()),
            ..Default::default()
        };
        let err = resolve_local_landing_source(&non_repo_worker_task, &repo_dir, |_| {
            Ok(Some(Some(non_repo_str.clone())))
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("not a Git repository"), "{err}");

        // 3. Valid Git worktree against a non-repo target_cwd -> rejected.
        let valid_wt_task = MissionTask {
            id: "iso-valid-wt".into(),
            isolation: TaskIsolation::Worktree,
            worktree_path: Some(wt_str.clone()),
            ..Default::default()
        };
        let err = resolve_local_landing_source(&valid_wt_task, &non_repo_dir, |_| Ok(None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not a Git repository"), "{err}");

        // 4. Valid Git worktree against an uncanonicalizable (missing) target_cwd -> rejected.
        let err = resolve_local_landing_source(&valid_wt_task, &missing_target, |_| Ok(None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("failed to canonicalize"), "{err}");

        // 5. Regular file path (indeterminate GitToplevel) as worktree_path -> rejected.
        let file_wt_task = MissionTask {
            id: "iso-file-wt".into(),
            isolation: TaskIsolation::Worktree,
            worktree_path: Some(plain_file.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let err = resolve_local_landing_source(&file_wt_task, &repo_dir, |_| Ok(None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("failed to determine Git repository top-level"), "{err}");

        // 6. Distinct linked Git worktree against valid Git target_cwd succeeds.
        assert_eq!(
            resolve_local_landing_source(&valid_wt_task, &repo_dir, |_| Ok(None)).unwrap(),
            LocalLandingSource::Worktree(wt_str)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn registration_and_board_lock_serializes_retry_clearing_against_concurrent_registration() {
        use std::sync::Barrier;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = std::env::temp_dir().join(format!(
            "zeron-nav-lock-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = NavigatorStore::open(&dir);
        store.reserve_pending_retry("deleg-old", "nav-1", "t1", "worker-1");
        assert_eq!(store.pending_retry_count("nav-1", "t1", None), 1);

        let reg_lock = store.registration_lock("nav-1");
        let barrier = Arc::new(Barrier::new(2));
        let cleared_old = Arc::new(AtomicBool::new(false));

        let store_b = store.clone();
        let reg_b = reg_lock.clone();
        let barrier_b = barrier.clone();
        let cleared_b = cleared_old.clone();
        let handle = std::thread::spawn(move || {
            // Wait until Thread A is inside `with_registration_and_board_lock`.
            barrier_b.wait();
            // Simulate concurrent registration acquiring `registration_lock` -> `board_lock`.
            with_registration_and_board_lock(&store_b, Some(&reg_b), "nav-1", || {
                // Thread A MUST have finished clearing before Thread B could acquire the locks.
                assert!(
                    cleared_b.load(Ordering::SeqCst),
                    "concurrent registration entered lock before retry clear completed"
                );
                assert_eq!(store_b.pending_retry_count("nav-1", "t1", None), 0);
                store_b.reserve_pending_retry("deleg-new", "nav-1", "t1", "worker-2");
            });
        });

        with_registration_and_board_lock(&store, Some(&reg_lock), "nav-1", || {
            barrier.wait();
            std::thread::sleep(std::time::Duration::from_millis(25));
            store.clear_pending_retries_for_task("nav-1", "t1");
            cleared_old.store(true, Ordering::SeqCst);
        });

        handle.join().unwrap();
        // Thread B's fresh post-clear reservation MUST survive intact!
        assert_eq!(store.pending_retry_count("nav-1", "t1", None), 1);

        // Also verify release_pending_retries_for_task inside the same lock helper.
        with_registration_and_board_lock(&store, Some(&reg_lock), "nav-1", || {
            assert_eq!(store.release_pending_retries_for_task("nav-1", "t1", 1), 1);
        });
        assert_eq!(store.pending_retry_count("nav-1", "t1", None), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_doc_board_is_conservatively_treated_as_referenced() {
        let doc = zeron_doc::SessionDoc::init("chat-1").unwrap();
        doc.doc()
            .get_map("meta")
            .insert("missionBoard", "{corrupt json")
            .unwrap();
        doc.commit();
        let res = doc.try_mission_board();
        assert!(res.is_err());
        assert!(!boards_confirm_worktree_unreferenced(
            [res],
            "wt-new",
            "/tmp/wt-new"
        ));
    }

    #[test]
    fn optimistic_board_lock_enforces_expected_timestamp_and_absent_precondition() {
        let t1 = Utc::now();
        let t2 = next_board_timestamp(Some(t1));
        let board = MissionBoard {
            mission_id: "m1".into(),
            updated_at: t2,
            ..Default::default()
        };

        // Matching timestamp succeeds.
        assert!(check_board_optimistic_lock(Some(&board), Some(t2), false).is_ok());
        // Stale timestamp fails with conflict marker.
        let err = check_board_optimistic_lock(Some(&board), Some(t1), false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("MISSION_BOARD_CONFLICT"), "{err}");
        // Missing board when expecting a timestamp fails with conflict marker.
        let err = check_board_optimistic_lock(None, Some(t2), false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("MISSION_BOARD_CONFLICT"), "{err}");
        // expect_absent fails if board already exists, succeeds when absent.
        let err = check_board_optimistic_lock(Some(&board), None, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("MISSION_BOARD_CONFLICT"), "{err}");
        assert!(check_board_optimistic_lock(None, None, true).is_ok());
        // Unconditional upsert (no expected_updated_at, expect_absent=false) remains allowed.
        assert!(check_board_optimistic_lock(Some(&board), None, false).is_ok());
    }

    #[test]
    fn crew_harness_connected_requires_active_account_and_fails_closed_on_discovery_error() {
        let codex_only = zeron_proto::AgentAccountsSnapshot {
            accounts: vec![zeron_proto::AgentAccount {
                id: "acc-1".into(),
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

        // Active Codex account -> connected; installed ClaudeCode with zero accounts -> disconnected!
        assert!(evaluate_crew_harness_connected(
            HarnessId::Codex,
            true,
            true,
            Some(&codex_only)
        ));
        assert!(!evaluate_crew_harness_connected(
            HarnessId::ClaudeCode,
            true,
            true,
            Some(&codex_only)
        ));
        assert!(!evaluate_crew_harness_connected(
            HarnessId::Mock,
            true,
            true,
            Some(&codex_only)
        ));

        // When account discovery fails (`None`), account-backed providers are conservatively
        // marked disconnected so cross-harness landing never blocks single-provider users.
        for account_backed in [
            HarnessId::Codex,
            HarnessId::ClaudeCode,
            HarnessId::Cursor,
            HarnessId::Grok,
            HarnessId::Devin,
            HarnessId::Opencode,
            HarnessId::Pi,
            HarnessId::Antigravity,
            HarnessId::Muse,
            HarnessId::Hermes,
        ] {
            assert!(
                !evaluate_crew_harness_connected(account_backed, true, true, None),
                "{account_backed:?} must be disconnected on account discovery failure"
            );
        }
        // Non-account-backed installed/enabled provider remains available.
        assert!(evaluate_crew_harness_connected(
            HarnessId::Fx,
            true,
            true,
            None
        ));

        // Single-provider cross-harness check does NOT enforce when second provider is disconnected.
        let mut preset = NavigatorSettings::default().resolve_preset(None);
        preset.cross_harness_review = true;
        let eligibility = vec![
            CrewHarnessEligibility {
                harness: HarnessId::Codex,
                installed: true,
                enabled: true,
                connected: evaluate_crew_harness_connected(
                    HarnessId::Codex,
                    true,
                    true,
                    Some(&codex_only),
                ),
            },
            CrewHarnessEligibility {
                harness: HarnessId::ClaudeCode,
                installed: true,
                enabled: true,
                connected: evaluate_crew_harness_connected(
                    HarnessId::ClaudeCode,
                    true,
                    true,
                    Some(&codex_only),
                ),
            },
        ];
        assert!(!preset.should_enforce_cross_harness_review(Some(HarnessId::Codex), &eligibility));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn auto_worktree_open_writers_excludes_read_only_and_tracks_pending_reservations() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble(
            dir.path(),
            Arc::new(crate::HarnessRegistry::new()),
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let parent_id = "nav-parent";
        core.workspace
            .create_chat(parent_id, None, Some(&core.device_id), None, None)
            .unwrap();
        core.workspace
            .set_chat_navigator(parent_id, ChatKind::Navigator, Some(&NavigatorConfig::default()))
            .unwrap();

        let mk_cfg = |sandbox: SandboxLevel| ChatConfig {
            harness: HarnessId::Mock,
            model: None,
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox,
            access: AccessMode::AutoAcceptEdits,
            plan: false,
        };

        // Create an open read-only scout delegation under parent_id.
        core.workspace
            .create_chat_with_parent(
                "scout-1",
                None,
                Some(&core.device_id),
                Some(mk_cfg(SandboxLevel::ReadOnly)),
                None,
                Some(parent_id.into()),
            )
            .unwrap();
        core.sessions
            .delegations()
            .register(crate::delegation::NewTask {
                parent_chat_id: parent_id.into(),
                parent_turn_id: "t1".into(),
                child_chat_id: "scout-1".into(),
                target_device_id: core.device_id.clone(),
                message_id: "m-scout".into(),
                harness: HarnessId::Mock,
                model: None,
                title: "Scout".into(),
                mode: zeron_proto::DelegationMode::Async,
                completion_wake: zeron_proto::CompletionWake::Always,
                baseline: zeron_proto::DelegationBaseline::default(),
            })
            .unwrap();

        // First auto writer sees 0 open writers (read-only scout is ignored!) and reserves itself.
        assert!(
            !rpc.decide_auto_worktree_and_reserve(parent_id, "writer-1"),
            "read-only scout must not force first writer into a worktree"
        );
        // Second concurrent auto writer arriving BEFORE writer-1 is delegated sees writer-1's
        // pending reservation and gets a worktree!
        assert!(
            rpc.decide_auto_worktree_and_reserve(parent_id, "writer-2"),
            "second concurrent auto writer must see pending reservation and use a worktree"
        );
        // Clearing writer-1 and writer-2 (e.g. archived/aborted) resets pending count back to 0.
        rpc.clear_pending_auto_writer("writer-1");
        rpc.clear_pending_auto_writer("writer-2");
        assert!(
            !rpc.decide_auto_worktree_and_reserve(parent_id, "writer-3"),
            "clearing reservations allows a fresh single writer to stay shared"
        );
        rpc.clear_pending_auto_writer("writer-3");

        // An open writable delegation counts as an open writer.
        core.workspace
            .create_chat_with_parent(
                "writer-open",
                None,
                Some(&core.device_id),
                Some(mk_cfg(SandboxLevel::WorkspaceWrite)),
                None,
                Some(parent_id.into()),
            )
            .unwrap();
        core.sessions
            .delegations()
            .register(crate::delegation::NewTask {
                parent_chat_id: parent_id.into(),
                parent_turn_id: "t1".into(),
                child_chat_id: "writer-open".into(),
                target_device_id: core.device_id.clone(),
                message_id: "m-writer".into(),
                harness: HarnessId::Mock,
                model: None,
                title: "Writer".into(),
                mode: zeron_proto::DelegationMode::Async,
                completion_wake: zeron_proto::CompletionWake::Always,
                baseline: zeron_proto::DelegationBaseline::default(),
            })
            .unwrap();
        assert!(
            rpc.decide_auto_worktree_and_reserve(parent_id, "writer-next"),
            "open writable child must trigger worktree for subsequent auto writer"
        );

        core.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn navigator_slot_queue_fifos_excess_workers_updates_board_and_preserves_hard_guardrails() {
        use zeron_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble(
            dir.path(),
            Arc::new(crate::HarnessRegistry::new()),
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let nav_id = "nav-slot-root";
        core.workspace
            .create_chat(nav_id, None, Some(&core.device_id), None, None)
            .unwrap();
        let mut settings = core.sessions.navigator().unwrap().settings();
        let mut preset = settings.resolve_preset(None);
        preset.allow_harnesses = vec![HarnessId::Mock];
        if let Some(spec) = preset
            .roles
            .iter_mut()
            .find(|r| r.role.eq_ignore_ascii_case("implementer"))
        {
            spec.max_threads = Some(6);
        }
        settings.presets.push(CrewPreset {
            id: "test-slot-fleet".into(),
            ..preset
        });
        settings.default_crew_preset_id = "test-slot-fleet".into();
        core.sessions
            .navigator()
            .unwrap()
            .set_settings(settings)
            .unwrap();

        let nav_cfg = NavigatorConfig {
            crew_preset_id: Some("test-slot-fleet".into()),
            max_concurrent_workers: Some(2),
            max_retries_per_task: Some(2),
            max_depth: Some(1),
            soft_budget_usd: Some(50.0),
            ..Default::default()
        };
        core.workspace
            .set_chat_navigator(nav_id, ChatKind::Navigator, Some(&nav_cfg))
            .unwrap();

        let mk_cfg = ChatConfig {
            harness: HarnessId::Mock,
            model: None,
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: AccessMode::AutoAcceptEdits,
            plan: false,
        };

        // Create 6 child worker chats and bind them to 6 Planned tasks on the Mission Board.
        let mut mission_tasks = Vec::new();
        for i in 1..=6 {
            let cid = format!("worker-{i}");
            core.workspace
                .create_chat_with_parent(
                    &cid,
                    None,
                    Some(&core.device_id),
                    Some(mk_cfg.clone()),
                    None,
                    Some(nav_id.into()),
                )
                .unwrap();
            mission_tasks.push(MissionTask {
                id: format!("task-{i}"),
                title: format!("Task {i}"),
                role: MissionRole::Implementer,
                status: MissionTaskStatus::Planned,
                worker_chat_id: Some(cid),
                harness: Some(HarnessId::Mock),
                ..Default::default()
            });
        }
        let board = MissionBoard {
            mission_id: "m-slots".into(),
            wave: 1,
            goal: "Parallel slot queue".into(),
            status: MissionStatus::Active,
            tasks: mission_tasks,
            updated_at: Utc::now(),
            ..Default::default()
        };
        core.doc_host.set_mission_board(nav_id, &board).unwrap();

        let make_run_cmd = |i: usize| {
            zeron_doc::SessionCommandPayload::Run {
                request: zeron_proto::RunRequest {
                    mcp: None,
                    prompt: format!("do task {i}"),
                    harness: Some(HarnessId::Mock),
                    model: None,
                    reasoning: None,
                    model_options: Default::default(),
                    cwd: dir.path().to_string_lossy().into_owned(),
                    sandbox: SandboxLevel::WorkspaceWrite,
                    auto_approve: false,
                    access: AccessMode::AutoAcceptEdits,
                    plan: false,
                    code_mode: false,
                    zeron_mcp_only: false,
                    resume: None,
                    attachments: Vec::new(),
                    worktree: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                    system_instructions: None,
                    disable_native_subagents: false,
                },
                message_id: format!("msg-{i}"),
            }
        };

        // Register 6 tasks with max_concurrent_workers = 2: first 2 start immediately,
        // next 4 queue for slots WITHOUT pausing the Mission Board!
        let mut task_ids = Vec::new();
        for i in 1..=6 {
            let RpcReply::Value(reply) = rpc
                .handle(
                    methods::REGISTER_DELEGATED_TASK,
                    json!({
                        "chatId": nav_id,
                        "childChatId": format!("worker-{i}"),
                        "messageId": format!("msg-{i}"),
                        "mode": "async",
                        "completionWake": "always",
                        "title": format!("Worker {i}"),
                    }),
                )
                .await
                .unwrap()
            else {
                panic!("expected value reply");
            };
            let tid = reply["taskId"].as_str().unwrap().to_owned();
            let queued = reply["queuedForSlot"].as_bool().unwrap();
            let awaiting = reply["awaitingSlot"].as_bool().unwrap();
            if i <= 2 {
                assert!(!queued && !awaiting, "worker-{i} should dispatch immediately");
                // Commit dispatched board state as MCP does for immediate launches.
                let mut b = core.doc_host.mission_board(nav_id).unwrap().unwrap();
                let mt = b.task_mut(&format!("task-{i}")).unwrap();
                mt.status = MissionTaskStatus::Running;
                mt.attempts = 1;
                core.doc_host.set_mission_board(nav_id, &b).unwrap();
            } else {
                assert!(queued && awaiting, "worker-{i} should queue for slot");
                let RpcReply::Value(enq) = rpc
                    .handle(
                        methods::UPDATE_DELEGATED_TASK,
                        json!({
                            "chatId": nav_id,
                            "taskId": tid,
                            "action": "enqueueSlot",
                            "command": make_run_cmd(i),
                            "missionTaskId": format!("task-{i}"),
                            "isReviewer": false,
                        }),
                    )
                    .await
                    .unwrap()
                else {
                    panic!("expected value reply");
                };
                assert_eq!(enq["ok"], true);
            }
            task_ids.push(tid);
            // Tiny sleep ensures strictly ascending created_at for deterministic FIFO order.
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }

        // Mission Board MUST still be Active (NOT PausedGuardrail!), and queued tasks remain Planned.
        let b = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        assert_eq!(b.status, MissionStatus::Active);
        assert!(b.pause_reason.is_none());
        assert_eq!(b.task("task-3").unwrap().status, MissionTaskStatus::Planned);
        assert_eq!(b.task("task-3").unwrap().attempts, 0);

        // Cancel queued task-6 before it ever launches -> payload removed and retry released.
        let RpcReply::Value(cancel_reply) = rpc
            .handle(
                methods::UPDATE_DELEGATED_TASK,
                json!({ "chatId": nav_id, "taskId": task_ids[5], "action": "cancel" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value reply");
        };
        assert_eq!(cancel_reply["ok"], true);
        assert!(core.sessions.delegations().take_slot_command(&task_ids[5]).is_none());

        // Settle worker-1 (acknowledge as completed) -> Supervisor must promote FIFO-oldest task-3!
        let RpcReply::Value(_) = rpc
            .handle(
                methods::UPDATE_DELEGATED_TASK,
                json!({
                    "chatId": nav_id,
                    "taskId": task_ids[0],
                    "action": "acknowledge",
                    "status": "completed",
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected value reply");
        };

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let tasks = core.sessions.delegations().of_parent(nav_id);
                let t3 = tasks.iter().find(|t| t.task_id == task_ids[2]).unwrap();
                let board = core.doc_host.mission_board(nav_id).unwrap().unwrap();
                if !t3.awaiting_slot && board.task("task-3").unwrap().status == MissionTaskStatus::Running {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("Supervisor must promote FIFO-oldest queued task-3 when worker-1 finishes");

        let tasks_now = core.sessions.delegations().of_parent(nav_id);
        assert!(
            !tasks_now.iter().find(|t| t.task_id == task_ids[2]).unwrap().awaiting_slot,
            "task-3 must be promoted"
        );
        assert!(
            tasks_now.iter().find(|t| t.task_id == task_ids[3]).unwrap().awaiting_slot,
            "task-4 must remain queued while 2 workers are dispatched"
        );
        let board_after = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        assert_eq!(board_after.task("task-3").unwrap().attempts, 1);
        assert_eq!(board_after.task("task-3").unwrap().status, MissionTaskStatus::Running);
        assert_eq!(board_after.task("task-4").unwrap().status, MissionTaskStatus::Planned);
        // Verify command was queued onto worker-3's SessionDoc.
        let cmds_w3 = core.doc_host.open("worker-3").unwrap().doc().read_commands().unwrap();
        assert!(
            !cmds_w3.is_empty(),
            "promoted worker-3 must have its queued SessionCommandPayload dispatched"
        );

        // Hard guardrail check: RetryLimit MUST still pause even while at concurrency cap!
        let mut b_retry = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        b_retry.tasks.push(MissionTask {
            id: "task-exhausted".into(),
            title: "Exhausted".into(),
            role: MissionRole::Implementer,
            worker_chat_id: Some("worker-exhausted".into()),
            attempts: 2,
            max_attempts: 2,
            ..Default::default()
        });
        core.doc_host.set_mission_board(nav_id, &b_retry).unwrap();
        core.workspace
            .create_chat_with_parent(
                "worker-exhausted",
                None,
                Some(&core.device_id),
                Some(mk_cfg.clone()),
                None,
                Some(nav_id.into()),
            )
            .unwrap();
        let retry_err = rpc
            .handle(
                methods::REGISTER_DELEGATED_TASK,
                json!({
                    "chatId": nav_id,
                    "childChatId": "worker-exhausted",
                    "messageId": "msg-exhausted",
                    "mode": "async",
                }),
            )
            .await
            .err()
            .expect("RetryLimit must fail")
            .to_string();
        assert!(retry_err.contains("RetryLimit"), "{retry_err}");
        let b_paused = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        assert_eq!(b_paused.status, MissionStatus::PausedGuardrail);
        assert!(matches!(
            b_paused.pause_reason,
            Some(MissionPauseReason::RetryLimit { .. })
        ));

        // Unpause board and test runaway queue ceiling (max(2*4, 24) = 24 open children).
        let mut b_reset = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        b_reset.status = MissionStatus::Active;
        b_reset.pause_reason = None;
        core.doc_host.set_mission_board(nav_id, &b_reset).unwrap();
        // Currently 4 open children (worker-2, worker-3, worker-4, worker-5). Add 20 more -> 24 open.
        for i in 10..30 {
            let cid = format!("worker-extra-{i}");
            core.workspace
                .create_chat_with_parent(
                    &cid,
                    None,
                    Some(&core.device_id),
                    Some(mk_cfg.clone()),
                    None,
                    Some(nav_id.into()),
                )
                .unwrap();
            let RpcReply::Value(r) = rpc
                .handle(
                    methods::REGISTER_DELEGATED_TASK,
                    json!({
                        "chatId": nav_id,
                        "childChatId": cid,
                        "messageId": format!("msg-extra-{i}"),
                        "mode": "async",
                    }),
                )
                .await
                .unwrap()
            else {
                panic!("expected value");
            };
            assert_eq!(r["queuedForSlot"], true);
        }
        // The 25th open child hits runaway queue_limit (24) and pauses with ConcurrencyCap!
        core.workspace
            .create_chat_with_parent(
                "worker-overflow",
                None,
                Some(&core.device_id),
                Some(mk_cfg.clone()),
                None,
                Some(nav_id.into()),
            )
            .unwrap();
        let cap_err = rpc
            .handle(
                methods::REGISTER_DELEGATED_TASK,
                json!({
                    "chatId": nav_id,
                    "childChatId": "worker-overflow",
                    "messageId": "msg-overflow",
                    "mode": "async",
                }),
            )
            .await
            .err()
            .expect("ConcurrencyCap ceiling must fail")
            .to_string();
        assert!(cap_err.contains("ConcurrencyCap"), "{cap_err}");
        let b_cap = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        assert_eq!(b_cap.status, MissionStatus::PausedGuardrail);
        assert!(matches!(
            b_cap.pause_reason,
            Some(MissionPauseReason::ConcurrencyCap { limit: 2 })
        ));

        // Hard guardrail check: SoftBudget MUST pause even when at concurrency cap!
        let mut b_budget = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        b_budget.status = MissionStatus::Active;
        b_budget.pause_reason = None;
        core.doc_host.set_mission_board(nav_id, &b_budget).unwrap();
        let budget_cfg = NavigatorConfig {
            soft_budget_usd: Some(0.01),
            ..nav_cfg.clone()
        };
        core.workspace
            .set_chat_navigator(nav_id, ChatKind::Navigator, Some(&budget_cfg))
            .unwrap();
        core.workspace
            .record_api_usage(
                "worker-2",
                "mock",
                zeron_proto::ApiUsage {
                    input: 1000,
                    output: 1000,
                    cost_nanos: 1_000_000_000,
                    ..Default::default()
                },
            )
            .unwrap();
        let budget_err = rpc
            .handle(
                methods::REGISTER_DELEGATED_TASK,
                json!({
                    "chatId": nav_id,
                    "childChatId": "worker-overflow",
                    "messageId": "msg-budget",
                    "mode": "async",
                }),
            )
            .await
            .err()
            .expect("SoftBudget must fail")
            .to_string();
        assert!(budget_err.contains("SoftBudget"), "{budget_err}");
        let b_soft = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        assert_eq!(b_soft.status, MissionStatus::PausedGuardrail);
        assert!(matches!(
            b_soft.pause_reason,
            Some(MissionPauseReason::SoftBudget { .. })
        ));

        // Hard guardrail check: DepthLimit MUST pause when a depth-1 sub-Navigator exceeds max_depth=1!
        let mut b_depth = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        b_depth.status = MissionStatus::Active;
        b_depth.pause_reason = None;
        core.doc_host.set_mission_board(nav_id, &b_depth).unwrap();
        core.workspace
            .set_chat_navigator(nav_id, ChatKind::Navigator, Some(&nav_cfg))
            .unwrap();
        core.workspace
            .create_chat_with_parent(
                "sub-nav-depth",
                None,
                Some(&core.device_id),
                Some(mk_cfg.clone()),
                None,
                Some(nav_id.into()),
            )
            .unwrap();
        core.workspace
            .set_chat_navigator("sub-nav-depth", ChatKind::Navigator, None)
            .unwrap();
        core.workspace
            .create_chat_with_parent(
                "grandchild-worker",
                None,
                Some(&core.device_id),
                Some(mk_cfg.clone()),
                None,
                Some("sub-nav-depth".into()),
            )
            .unwrap();
        let depth_err = rpc
            .handle(
                methods::REGISTER_DELEGATED_TASK,
                json!({
                    "chatId": "sub-nav-depth",
                    "childChatId": "grandchild-worker",
                    "messageId": "msg-depth",
                    "mode": "async",
                }),
            )
            .await
            .err()
            .expect("DepthLimit must fail")
            .to_string();
        assert!(depth_err.contains("DepthLimit"), "{depth_err}");
        let b_depth_paused = core.doc_host.mission_board(nav_id).unwrap().unwrap();
        assert_eq!(b_depth_paused.status, MissionStatus::PausedGuardrail);
        assert!(matches!(
            b_depth_paused.pause_reason,
            Some(MissionPauseReason::DepthLimit { max_depth: 1 })
        ));

        core.shutdown().await;
    }
}
