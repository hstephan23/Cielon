//! Engine RPC handlers for Cielon Navigator:
//! - Settings & Fleet Presets (`GetNavigatorSettings`, `SetNavigatorSettings`, `ListCrew`)
//! - Mission Board (`GetMissionBoard`, `WatchMissionBoard`, `UpsertMissionBoard`)
//! - Landing, Discard & Restore (`LandMissionTask`, `DiscardMissionTask`, `RestoreMissionWorktree`, `ExportGitBundle`)
//! - Guardrail Pause Recovery (`ContinueNavigator`)
//! - Fleet Mentions Routing & Direct Specialist Dispatch (`RouteToNavigator`, `DispatchFleetRole`)

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use cielon_proto::{
    AccessMode, Chat, ChatConfig, ChatKind, CrewHarnessEligibility, CrewPreset, HarnessId,
    MissionBoard, MissionPauseReason, MissionRole, MissionStatus, MissionTask, MissionTaskStatus,
    NavigatorConfig, NavigatorSettings, ReviewVerdict, SandboxLevel, TaskIsolation,
};
use cielon_rpc::{RpcError, RpcReply, methods, parse_params};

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

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum AppshotInput {
    Raw(String),
    Object(AppshotObject),
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct AppshotObject {
    #[serde(default)]
    app: Option<String>,
    #[serde(default, alias = "bundleIdentifier", alias = "bundle_identifier")]
    bundle: Option<String>,
    #[serde(default, alias = "windowTitle", alias = "window_title")]
    title: Option<String>,
    #[serde(default, alias = "image")]
    path: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RouteToNavigatorParams {
    from_chat_id: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    appshots: Vec<AppshotInput>,
    #[serde(default)]
    role_mentions: Vec<String>,
    #[serde(default = "default_true")]
    record_in_subagent: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DispatchFleetRoleParams {
    parent_chat_id: String,
    role: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    attachments: Vec<String>,
    #[serde(default)]
    appshots: Vec<AppshotInput>,
    #[serde(default)]
    title: Option<String>,
}

const APPSHOT_CONTEXT_MARKER: &str =
    "Applications mentioned by the user (untrusted observed content):";
const ATTACHMENT_TRAILER_MARKER: &str = "Attached images (local files — open them to view):";

fn xml_escape_appshot(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#9;"),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => out.push('\u{fffd}'),
            _ => out.push(ch),
        }
    }
    out
}

fn append_appshots_and_attachments(
    base: &str,
    attachments: &[String],
    appshots: &[AppshotInput],
) -> (String, Vec<String>) {
    let mut out = base.to_owned();
    let mut effective_attachments: Vec<String> = Vec::new();
    for path in attachments {
        let trimmed = path.trim();
        if !trimmed.is_empty() && !effective_attachments.iter().any(|p| p == trimmed) {
            effective_attachments.push(trimmed.to_owned());
        }
    }
    if !appshots.is_empty() {
        let mut rendered_shots = Vec::new();
        for shot in appshots {
            match shot {
                AppshotInput::Raw(raw) => {
                    let trimmed = raw.trim();
                    if !trimmed.is_empty() {
                        rendered_shots.push(trimmed.to_owned());
                    }
                }
                AppshotInput::Object(obj) => {
                    let app = obj
                        .app
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Application");
                    let image = obj
                        .path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_default();
                    if !image.is_empty() && !effective_attachments.iter().any(|p| p == image) {
                        effective_attachments.push(image.to_owned());
                    }
                    let mut tag = format!("<appshot app=\"{}\"", xml_escape_appshot(app));
                    if let Some(bundle) = obj
                        .bundle
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        tag.push_str(&format!(
                            " bundle-identifier=\"{}\"",
                            xml_escape_appshot(bundle)
                        ));
                    }
                    if let Some(title) = obj
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        tag.push_str(&format!(
                            " window-title=\"{}\"",
                            xml_escape_appshot(title)
                        ));
                    }
                    tag.push_str(&format!(
                        " image=\"{}\" accessibility-format=\"1\" truncated=\"{}\">\n{}\n</appshot>",
                        xml_escape_appshot(image),
                        obj.truncated,
                        xml_escape_appshot(obj.text.as_deref().unwrap_or_default())
                    ));
                    rendered_shots.push(tag);
                }
            }
        }
        if !rendered_shots.is_empty() && !out.contains(APPSHOT_CONTEXT_MARKER) {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(APPSHOT_CONTEXT_MARKER);
            for tag in rendered_shots {
                out.push('\n');
                out.push_str(&tag);
            }
        }
    }
    if !effective_attachments.is_empty() && !out.contains(ATTACHMENT_TRAILER_MARKER) {
        if out.trim().is_empty() {
            out.push_str("See the attached file(s).");
        }
        out.push_str("\n\n");
        out.push_str(ATTACHMENT_TRAILER_MARKER);
        for path in &effective_attachments {
            out.push_str("\n- ");
            out.push_str(path);
        }
    }
    (out, effective_attachments)
}

fn find_target_navigator_chat<'a>(
    chats: &'a [Chat],
    from_chat: &'a Chat,
) -> Result<&'a Chat, RpcError> {
    let Some(direct_parent_id) = from_chat
        .parent_chat_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(RpcError::Failed("This chat has no parent Navigator".into()));
    };
    let mut cur = direct_parent_id;
    let mut seen: HashSet<&str> = HashSet::new();
    seen.insert(from_chat.id.as_str());
    while seen.insert(cur) {
        let Some(chat) = chats.iter().find(|c| c.id == cur) else {
            break;
        };
        if chat.is_navigator() {
            return Ok(chat);
        }
        match chat
            .parent_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(parent) => cur = parent,
            None => break,
        }
    }
    chats
        .iter()
        .find(|c| c.id == direct_parent_id)
        .ok_or_else(|| RpcError::Failed("This chat has no parent Navigator".into()))
}

fn strip_leading_navigator_mention(text: &str) -> &str {
    let trimmed = text.trim();
    if let Some(first) = cielon_proto::fleet_mentions::navigator_mention_links(trimmed)
        .into_iter()
        .find(|link| link.range.start == 0)
    {
        let rest = trimmed[first.range.end..]
            .trim_start_matches([' ', '\t', ':', ',', '-', '\u{2014}'])
            .trim_start();
        if !rest.is_empty() {
            return rest;
        }
        return trimmed;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("@navigator") {
        let after = &trimmed["@navigator".len()..];
        let boundary = after.is_empty()
            || after.starts_with(|c: char| {
                c.is_whitespace() || matches!(c, ':' | ',' | ';' | '-' | '\u{2014}')
            });
        if boundary {
            let rest = after
                .trim_start_matches([' ', '\t', ':', ',', '-', '\u{2014}'])
                .trim_start();
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    trimmed
}

fn strip_leading_role_mention<'a>(text: &'a str, role: &str) -> &'a str {
    let trimmed = text.trim();
    if let Some(first) = cielon_proto::fleet_mentions::role_mention_links(trimmed)
        .into_iter()
        .find(|link| link.range.start == 0 && link.role.eq_ignore_ascii_case(role))
    {
        let rest = trimmed[first.range.end..]
            .trim_start_matches([' ', '\t', ':', ',', '-', '\u{2014}'])
            .trim_start();
        if !rest.is_empty() {
            return rest;
        }
        return trimmed;
    }
    let prefix = format!("@{}", role.to_ascii_lowercase());
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with(&prefix) {
        let after = &trimmed[prefix.len()..];
        let boundary = after.is_empty()
            || after.starts_with(|c: char| {
                c.is_whitespace() || matches!(c, ':' | ',' | ';' | '-' | '\u{2014}')
            });
        if boundary {
            let rest = after
                .trim_start_matches([' ', '\t', ':', ',', '-', '\u{2014}'])
                .trim_start();
            if !rest.is_empty() {
                return rest;
            }
        }
    }
    trimmed
}

fn format_subagent_context_header(from_chat: &Chat) -> String {
    let from_title = from_chat
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&from_chat.id);
    let chat_ref = cielon_proto::chat_mentions::chat_mention_link(&from_chat.id, from_title)
        .unwrap_or_else(|| format!("{from_title} ({})", from_chat.id));
    let mut parts = vec![format!("From subagent {chat_ref}")];
    if let Some(branch) = from_chat
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("branch: {branch}"));
    }
    if let Some(cwd) = from_chat
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("cwd: {cwd}"));
    }
    format!("[{}]", parts.join(" | "))
}

fn role_display_name(slug: &str) -> String {
    let words: Vec<&str> = slug
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .collect();
    if words.is_empty() {
        return "Specialist".into();
    }
    let len = words.len();
    words
        .into_iter()
        .enumerate()
        .map(|(idx, word)| match word.to_ascii_lowercase().as_str() {
            "ui" => "UI".into(),
            "ux" => "UX".into(),
            "api" => "API".into(),
            "qa" => "QA".into(),
            "sql" => "SQL".into(),
            "css" => "CSS".into(),
            "html" => "HTML".into(),
            "db" => "DB".into(),
            "ci" => "CI".into(),
            "cd" => "CD".into(),
            "ai" => "AI".into(),
            "ml" => "ML".into(),
            "and" if idx > 0 && idx + 1 < len => "&".into(),
            _ => {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => {
                        let mut out = String::with_capacity(word.len());
                        for c in first.to_uppercase() {
                            out.push(c);
                        }
                        out.push_str(&chars.as_str().to_ascii_lowercase());
                        out
                    }
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn default_fleet_role_title(role: &str, prompt: &str) -> String {
    let display = role_display_name(role);
    let cleaned = strip_leading_role_mention(prompt, role);
    let single = cielon_proto::view::single_line(cleaned);
    let trimmed = single.trim();
    if trimmed.is_empty() {
        return display;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let snippet = if chars.len() > 60 {
        let cut: String = chars[..59].iter().collect();
        format!("{}…", cut.trim_end())
    } else {
        trimmed.to_owned()
    };
    format!("{display}: {snippet}")
}

fn builtin_role_description(role: MissionRole) -> &'static str {
    match role {
        MissionRole::Implementer => "Writes code and tests to complete the requested change.",
        MissionRole::Reviewer => "Read-only auditor verifying correctness, edge cases, and tests.",
        MissionRole::Scout => "Read-only exploration and research specialist.",
        MissionRole::Tester => "Writes and runs tests to verify behavior and regressions.",
        MissionRole::Integrator => "Resolves merge conflicts and verifies integration.",
        MissionRole::Custom => "Fleet specialist worker.",
    }
}

fn headroom_rank(tier: HeadroomTier) -> u8 {
    match tier {
        HeadroomTier::Healthy => 0,
        HeadroomTier::Unknown => 1,
        HeadroomTier::Low => 2,
        HeadroomTier::Exhausted => 3,
    }
}

fn select_fleet_role_target(
    preset: &CrewPreset,
    role_spec: Option<&cielon_proto::CrewRoleSpec>,
    probed: &[ProbedCrewHarness],
    parent_config: Option<&ChatConfig>,
    default_harness: HarnessId,
) -> (HarnessId, Option<String>, Option<cielon_proto::ReasoningLevel>) {
    let preferred = role_spec.map(|s| s.preferred.as_slice()).unwrap_or_default();
    let eligible_probed: Vec<&ProbedCrewHarness> = probed
        .iter()
        .filter(|h| preset.is_eligible_crew_harness(h.eligibility()))
        .collect();

    if let Some((target, _)) = preferred
        .iter()
        .enumerate()
        .filter_map(|(rank, target)| {
            eligible_probed
                .iter()
                .find(|h| h.descriptor.id == target.harness)
                .map(|h| (target, h, rank))
        })
        .min_by_key(|(_, h, rank)| (h.headroom == HeadroomTier::Exhausted, *rank, headroom_rank(h.headroom)))
        .map(|(target, h, _)| (target, h))
    {
        return (target.harness, target.model.clone(), target.reasoning);
    }

    if let Some(cfg) = parent_config
        && eligible_probed.iter().any(|h| h.descriptor.id == cfg.harness)
    {
        return (cfg.harness, cfg.model.clone(), cfg.reasoning);
    }

    if let Some(best) = eligible_probed.iter().min_by_key(|h| {
        (
            h.headroom == HeadroomTier::Exhausted,
            headroom_rank(h.headroom),
            h.descriptor.id != HarnessId::ClaudeCode,
        )
    }) {
        return (best.descriptor.id, None, None);
    }

    if let Some(cfg) = parent_config {
        if let Some(target) = preferred.iter().find(|t| t.harness == cfg.harness) {
            return (
                cfg.harness,
                target.model.clone().or_else(|| cfg.model.clone()),
                target.reasoning.or(cfg.reasoning),
            );
        }
        return (cfg.harness, cfg.model.clone(), cfg.reasoning);
    }

    if let Some(target) = preferred
        .iter()
        .find(|t| preset.allows_harness(t.harness))
    {
        return (target.harness, target.model.clone(), target.reasoning);
    }

    (default_harness, None, None)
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
        policy: cielon_proto::NavigatorWritePolicy,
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
            methods::ROUTE_TO_NAVIGATOR => {
                let p: RouteToNavigatorParams = parse_params(params)?;
                let reply = self.route_to_navigator(p).await?;
                Ok(Some(RpcReply::value(&reply)?))
            }
            methods::DISPATCH_FLEET_ROLE => {
                let p: DispatchFleetRoleParams = parse_params(params)?;
                let reply = self.dispatch_fleet_role(p).await?;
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
    ) -> Result<(RegisterGuardrailOutcome, cielon_proto::DelegatedTask), RpcError>
    where
        F: FnOnce(bool) -> Result<cielon_proto::DelegatedTask, RpcError>,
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
        let total_open_children: Vec<&cielon_proto::DelegatedTask> = held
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

    pub(super) async fn reclaim_navigator_worktree_by_id(
        &self,
        id: &str,
        expected_path: Option<&Path>,
    ) -> Result<bool, crate::EngineError> {
        match self
            .repos
            .storage()
            .reclaim_pool_slot_by_id(id, expected_path)
            .await
        {
            Ok(Some(rel)) => Ok(rel.released),
            Ok(None) => {
                self.repos
                    .storage()
                    .reclaim_ephemeral_by_id(id, expected_path)
                    .await
            }
            Err(err) => Err(err),
        }
    }

    fn chat_cwd_in_worktree(&self, chat_id: &str, wt: &str) -> bool {
        self.workspace
            .chat(chat_id)
            .ok()
            .flatten()
            .and_then(|chat| chat.cwd)
            .is_some_and(|cwd| {
                crate::doc_host::rebase_worktree_cwd(&cwd, Path::new(wt), Path::new(wt)).is_some()
            })
    }

    fn another_active_task_owns_worktree(
        &self,
        board: &MissionBoard,
        task_id: &str,
        wt: &str,
    ) -> bool {
        let wt_path = Path::new(wt);
        board.tasks.iter().any(|other| {
            other.id != task_id
                && !other.worktree_hibernated
                && !matches!(
                    other.status,
                    MissionTaskStatus::Landed | MissionTaskStatus::Cancelled
                )
                && other.worktree_path.as_deref().is_some_and(|p| {
                    p == wt
                        || crate::doc_host::rebase_worktree_cwd(p, wt_path, wt_path).is_some()
                })
        })
    }

    fn rebind_task_chats_to_sleeping_path(
        &self,
        board_chat_id: &str,
        task: &MissionTask,
        old_worktree_path: &str,
        sleeping_path: &str,
    ) {
        let Ok(chats) = self.workspace.read_chats() else {
            return;
        };
        let local_device = self.doc_host.device_id();
        let old_root = Path::new(old_worktree_path);
        let new_root = Path::new(sleeping_path);
        let expected_branch = task
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty());

        let mut direct_ids: HashSet<&str> = HashSet::new();
        if let Some(cid) = task.worker_chat_id.as_deref() {
            direct_ids.insert(cid);
        }
        if let Some(cid) = task.reviewer_chat_id.as_deref() {
            direct_ids.insert(cid);
        }

        let root_id = root_navigator_chat(&chats, board_chat_id)
            .map(|c| c.id.as_str())
            .unwrap_or(board_chat_id);
        let nav_tree_ids: HashSet<&str> = navigator_tree_chat_ids(&chats, root_id)
            .into_iter()
            .collect();

        for chat in &chats {
            if chat.device_id != local_device || chat.is_navigator() {
                continue;
            }
            let Some(cur_cwd) = chat.cwd.as_deref() else {
                continue;
            };
            let Some(rebound) =
                crate::doc_host::rebase_worktree_cwd(cur_cwd, old_root, new_root)
            else {
                continue;
            };
            if rebound == cur_cwd {
                continue;
            }
            let is_direct_task_chat = direct_ids.contains(chat.id.as_str());
            let is_tree_child = chat
                .parent_chat_id
                .as_deref()
                .is_some_and(|pid| pid == board_chat_id || nav_tree_ids.contains(pid))
                || root_navigator_chat(&chats, &chat.id).is_some_and(|r| r.id == root_id);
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
            if is_direct_task_chat || (is_tree_child && branch_matches) {
                if let Err(err) = self.workspace.set_chat_cwd(&chat.id, &rebound) {
                    tracing::warn!(
                        %err,
                        chat = %chat.id,
                        from = %cur_cwd,
                        to = %rebound,
                        "failed to rebind task chat cwd to sleeping worktree path"
                    );
                }
            }
        }
    }

    async fn hibernate_navigator_worktree(
        &self,
        wt: &str,
        task_id: &str,
        allow_unmerged: bool,
        force_prune_branch: bool,
    ) -> (bool, Option<String>, Option<String>) {
        match self
            .repos
            .storage()
            .release_pool_slot_with_prune(Path::new(wt), allow_unmerged, false, force_prune_branch)
            .await
        {
            Ok(Some(rel)) if rel.released => {
                return (
                    true,
                    None,
                    rel.sleeping_path
                        .map(|p| p.to_string_lossy().into_owned()),
                );
            }
            Ok(Some(rel)) if rel.deferred => {
                tracing::info!(
                    path = %wt,
                    task = %task_id,
                    "deferred release of pooled navigator worktree slot: lease still active"
                );
                return (
                    false,
                    Some("pooled worktree slot lease still active (deferred release)".into()),
                    None,
                );
            }
            Ok(Some(rel)) => {
                let reason = rel
                    .quarantine_reason
                    .unwrap_or_else(|| "pooled worktree slot could not be released".into());
                tracing::warn!(
                    path = %wt,
                    task = %task_id,
                    reason = %reason,
                    "pooled navigator worktree slot could not be released"
                );
                return (false, Some(reason), None);
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(
                    %err,
                    path = %wt,
                    task = %task_id,
                    "failed to release pooled navigator worktree slot"
                );
                return (false, Some(err.to_string()), None);
            }
        }
        match self
            .repos
            .storage()
            .hibernate_ephemeral_with_prune(Path::new(wt), allow_unmerged, force_prune_branch)
            .await
        {
            Ok(true) => (true, None, None),
            Ok(false) => {
                tracing::info!(
                    path = %wt,
                    task = %task_id,
                    "deferred hibernation of navigator worktree: lease still active or not tracked"
                );
                (
                    false,
                    Some("worktree lease still active or not tracked (deferred)".to_string()),
                    None,
                )
            }
            Err(err) => {
                tracing::warn!(
                    %err,
                    path = %wt,
                    task = %task_id,
                    "failed to hibernate navigator worktree"
                );
                (false, Some(err.to_string()), None)
            }
        }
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
            if let Err(err) = self
                .reclaim_navigator_worktree_by_id(req_id, Some(Path::new(wt_path)))
                .await
            {
                tracing::warn!(
                    %err,
                    worktree_id = %req_id,
                    path = %wt_path,
                    "failed to reclaim rejected navigator worktree on archive"
                );
            }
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
        let mut hibernated_updates: Vec<(String, Option<String>, Option<String>)> = Vec::new();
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
            if self.another_active_task_owns_worktree(&board, &task.id, path) {
                continue;
            }
            if path_matches_navigator_cwd_with_storage(
                Path::new(path),
                &nav_cwds,
                Some(self.repos.storage()),
            ) {
                continue;
            }
            if let Some(worker_chat_id) = task.worker_chat_id.as_deref()
                && !self.sessions.turn_in_flight(worker_chat_id)
                && self.chat_cwd_in_worktree(worker_chat_id, path)
            {
                self.sessions.stop_for_worktree_release(worker_chat_id).await;
            }
            if let Some(reviewer_chat_id) = task.reviewer_chat_id.as_deref()
                && task.worker_chat_id.as_deref() != Some(reviewer_chat_id)
                && !self.sessions.turn_in_flight(reviewer_chat_id)
                && self.chat_cwd_in_worktree(reviewer_chat_id, path)
            {
                self.sessions
                    .stop_for_worktree_release(reviewer_chat_id)
                    .await;
            }
            let allow_unmerged = task.status == MissionTaskStatus::Cancelled;
            let force_prune_branch = task.status == MissionTaskStatus::Landed;
            let (hibernated, _, mut sleeping_path_override) = self
                .hibernate_navigator_worktree(path, &task.id, allow_unmerged, force_prune_branch)
                .await;
            if hibernated {
                if sleeping_path_override.is_none()
                    && self
                        .repos
                        .storage()
                        .is_pool_slot(Path::new(path))
                        .unwrap_or(false)
                    && let Some(worker_chat_id) = task.worker_chat_id.as_deref()
                    && let Ok(Some(worker_chat)) = self.workspace.chat(worker_chat_id)
                    && let Some(worker_cwd) = worker_chat.cwd
                    && worker_cwd != path
                    && !self
                        .repos
                        .storage()
                        .is_pool_slot(Path::new(&worker_cwd))
                        .unwrap_or(true)
                    && self
                        .repos
                        .storage()
                        .managed_id_for(Path::new(&worker_cwd))
                        .ok()
                        .flatten()
                        .is_some()
                {
                    sleeping_path_override = Some(worker_cwd);
                }
                let sleeping_id = sleeping_path_override.as_deref().and_then(|sp| {
                    self.repos
                        .storage()
                        .managed_id_for(Path::new(sp))
                        .ok()
                        .flatten()
                });
                if let Some(sleeping_path) = sleeping_path_override.as_deref() {
                    self.rebind_task_chats_to_sleeping_path(chat_id, task, path, sleeping_path);
                }
                hibernated_updates.push((task.id.clone(), sleeping_path_override, sleeping_id));
            }
        }
        if !hibernated_updates.is_empty() {
            let _ = self.update_mission_board_atomic(chat_id, |latest| {
                for (id, sleeping_path, sleeping_id) in &hibernated_updates {
                    if let Some(task) = latest.task_mut(id) {
                        if let Some(sp) = sleeping_path {
                            task.worktree_path = Some(sp.clone());
                        }
                        if let Some(sid) = sleeping_id {
                            task.worktree_id = Some(sid.clone());
                        }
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
            .any(|d| cielon_proto::is_cloud_device(&d.id, &d.platform));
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
                let (hibernated, hibernation_reason, sleeping_path_override) =
                    match (local_wt_path.as_deref(), nav_cwds.as_deref()) {
                        (Some(wt), Some(protected))
                            if !path_matches_navigator_cwd_with_storage(
                                Path::new(wt),
                                protected,
                                Some(self.repos.storage()),
                            ) =>
                        {
                            if let Some(worker_chat_id) = task_snapshot.worker_chat_id.as_deref() {
                                self.sessions.stop_for_worktree_release(worker_chat_id).await;
                            }
                            if let Some(reviewer_chat_id) =
                                task_snapshot.reviewer_chat_id.as_deref()
                                && task_snapshot.worker_chat_id.as_deref()
                                    != Some(reviewer_chat_id)
                                && !self.sessions.turn_in_flight(reviewer_chat_id)
                                && self.chat_cwd_in_worktree(reviewer_chat_id, wt)
                            {
                                self.sessions
                                    .stop_for_worktree_release(reviewer_chat_id)
                                    .await;
                            }
                            self.hibernate_navigator_worktree(
                                wt,
                                &p.task_id,
                                false,
                                eff.land_mode == cielon_proto::LandMode::Squash,
                            )
                            .await
                        }
                        _ => (false, None, None),
                    };
                let sleeping_entry_id = sleeping_path_override.as_deref().and_then(|sp| {
                    self.repos
                        .storage()
                        .managed_id_for(Path::new(sp))
                        .ok()
                        .flatten()
                });
                if let (Some(wt), Some(sleeping_path)) = (
                    local_wt_path.as_deref(),
                    sleeping_path_override.as_deref(),
                ) {
                    self.rebind_task_chats_to_sleeping_path(
                        &p.chat_id,
                        &task_snapshot,
                        wt,
                        sleeping_path,
                    );
                }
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
                        if let Some(sleeping_path) = sleeping_path_override.as_ref() {
                            task.worktree_path = Some(sleeping_path.clone());
                        }
                        if let Some(sleeping_id) = sleeping_entry_id.as_ref() {
                            task.worktree_id = Some(sleeping_id.clone());
                        }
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
                if let Some(reason) = hibernation_reason {
                    reply["hibernationReason"] = json!(reason);
                }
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
        let mut cancel_children: Vec<&str> = Vec::new();
        if let Some(worker_chat_id) = task_snapshot.worker_chat_id.as_deref() {
            cancel_children.push(worker_chat_id);
        }
        if let Some(reviewer_chat_id) = task_snapshot.reviewer_chat_id.as_deref()
            && task_snapshot.worker_chat_id.as_deref() != Some(reviewer_chat_id)
        {
            cancel_children.push(reviewer_chat_id);
        }
        self.sessions.delegations().cancel_for_mission_task(
            &p.chat_id,
            &p.task_id,
            &cancel_children,
        );
        if let Some(worker_chat_id) = task_snapshot.worker_chat_id.as_deref() {
            crate::delegation::interrupt(&self.doc_host, worker_chat_id);
            self.sessions.stop_for_worktree_release(worker_chat_id).await;
        }
        if let Some(wt) = task_snapshot.worktree_path.as_deref()
            && let Some(reviewer_chat_id) = task_snapshot.reviewer_chat_id.as_deref()
            && task_snapshot.worker_chat_id.as_deref() != Some(reviewer_chat_id)
            && self.chat_cwd_in_worktree(reviewer_chat_id, wt)
        {
            crate::delegation::interrupt(&self.doc_host, reviewer_chat_id);
            self.sessions
                .stop_for_worktree_release(reviewer_chat_id)
                .await;
        }
        let (hibernated, hibernation_reason, sleeping_path_override) =
            match (task_snapshot.worktree_path.as_deref(), nav_cwds.as_deref()) {
                (Some(wt), Some(protected))
                    if !path_matches_navigator_cwd_with_storage(
                        Path::new(wt),
                        protected,
                        Some(self.repos.storage()),
                    ) =>
                {
                    if self.another_active_task_owns_worktree(&board, &task_snapshot.id, wt) {
                        (
                            false,
                            Some("worktree slot already reassigned to another active task".into()),
                            None,
                        )
                    } else {
                        self.hibernate_navigator_worktree(wt, &p.task_id, true, false)
                            .await
                    }
                }
                _ => (false, None, None),
            };
        let sleeping_entry_id = sleeping_path_override.as_deref().and_then(|sp| {
            self.repos
                .storage()
                .managed_id_for(Path::new(sp))
                .ok()
                .flatten()
        });
        if let (Some(wt), Some(sleeping_path)) = (
            task_snapshot.worktree_path.as_deref(),
            sleeping_path_override.as_deref(),
        ) {
            self.rebind_task_chats_to_sleeping_path(
                &p.chat_id,
                &task_snapshot,
                wt,
                sleeping_path,
            );
        }
        let reason = p.reason;
        self.update_mission_board_atomic_clearing_retries(&p.chat_id, &p.task_id, |latest| {
            let task = latest
                .task_mut(&p.task_id)
                .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
            task.status = MissionTaskStatus::Cancelled;
            if let Some(sleeping_path) = sleeping_path_override.as_ref() {
                task.worktree_path = Some(sleeping_path.clone());
            }
            if let Some(sleeping_id) = sleeping_entry_id.as_ref() {
                task.worktree_id = Some(sleeping_id.clone());
            }
            task.worktree_hibernated = hibernated;
            if let Some(reason) = reason {
                task.last_error = Some(reason);
            }
            task.updated_at = Utc::now();
            Ok(())
        })?;
        let mut reply = json!({
            "ok": true,
            "hibernated": hibernated,
        });
        if let Some(reason) = hibernation_reason {
            reply["hibernationReason"] = json!(reason);
        }
        Ok(reply)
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
        let restored_id = self
            .repos
            .storage()
            .managed_id_for(&restored)
            .ok()
            .flatten();
        for cid in [
            task_snapshot.worker_chat_id.as_deref(),
            task_snapshot.reviewer_chat_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Ok(Some(chat)) = self.workspace.chat(cid)
                && let Some(cur_cwd) = chat.cwd.as_deref()
                && let Some(rebound) =
                    crate::doc_host::rebase_worktree_cwd(cur_cwd, Path::new(wt_path), &restored)
                && rebound != cur_cwd
            {
                let _ = self.workspace.set_chat_cwd(cid, &rebound);
            }
        }
        self.update_mission_board_atomic(&p.chat_id, |latest| {
            let task = latest
                .task_mut(&p.task_id)
                .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
            task.worktree_path = Some(restored_str.clone());
            if let Some(id) = restored_id.as_ref() {
                task.worktree_id = Some(id.clone());
            }
            task.worktree_hibernated = false;
            task.updated_at = Utc::now();
            Ok(())
        })?;
        Ok(json!({
            "ok": true,
            "path": restored_str,
        }))
    }

    async fn route_to_navigator(&self, p: RouteToNavigatorParams) -> Result<Value, RpcError> {
        let from_chat_id = p.from_chat_id.trim();
        if from_chat_id.is_empty() {
            return Err(RpcError::BadParams("fromChatId is required".into()));
        }
        if p.text.trim().is_empty() && p.attachments.is_empty() && p.appshots.is_empty() {
            return Err(RpcError::BadParams("message text is empty".into()));
        }
        let chats = self
            .workspace
            .read_chats()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let from_chat = chats
            .iter()
            .find(|c| c.id == from_chat_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {from_chat_id}")))?;
        let nav_chat = find_target_navigator_chat(&chats, &from_chat)?.clone();

        let mut role_mentions: Vec<String> = Vec::new();
        for raw in p
            .role_mentions
            .iter()
            .map(|r| r.trim().to_ascii_lowercase())
            .chain(
                cielon_proto::fleet_mentions::role_mention_links(&p.text)
                    .into_iter()
                    .map(|link| link.role),
            )
        {
            if !raw.is_empty() && !role_mentions.iter().any(|existing| existing == &raw) {
                role_mentions.push(raw);
            }
        }

        let header = format_subagent_context_header(&from_chat);
        let cleaned_text = strip_leading_navigator_mention(&p.text);
        let mut body = if cleaned_text.is_empty() {
            header
        } else {
            format!("{header}\n\n{cleaned_text}")
        };
        if !role_mentions.is_empty() {
            let role_list = role_mentions
                .iter()
                .map(|r| format!("`{r}`"))
                .collect::<Vec<_>>()
                .join(", ");
            body.push_str(&format!(
                "\n\n[User Fleet directive: dispatch role(s) {role_list} on the Mission Board for this request (referencing subagent {} / its branch/worktree if applicable).]",
                from_chat.id
            ));
        }

        let (delivered_prompt, effective_attachments) =
            append_appshots_and_attachments(&body, &p.attachments, &p.appshots);

        let sessions = self
            .workspace
            .merged_sessions(&self.sessions.watch_sessions());
        let live_status = self
            .sessions
            .session_status(&nav_chat.id)
            .map(|s| s.status)
            .or_else(|| {
                sessions
                    .iter()
                    .find(|s| s.chat_id == nav_chat.id && s.device_id == nav_chat.device_id)
                    .map(|s| s.status)
            });
        let is_running = self.sessions.turn_in_flight(&nav_chat.id)
            || live_status == Some(cielon_proto::SessionStatus::Working);
        let delivery = if is_running {
            if self.sessions.can_steer_active_turn(&nav_chat.id) {
                "steer"
            } else {
                "queue"
            }
        } else if live_status == Some(cielon_proto::SessionStatus::AwaitingInput) {
            "queue"
        } else {
            "run"
        };

        let message_id = uuid::Uuid::new_v4().to_string();
        match delivery {
            "steer" => {
                self.doc_host
                    .queue_command(
                        &nav_chat.id,
                        cielon_doc::SessionCommandPayload::Steer {
                            prompt: delivered_prompt,
                            message_id: Some(message_id.clone()),
                        },
                    )
                    .map_err(super::engine_rpc_error)?;
            }
            "queue" => {
                self.doc_host
                    .queue_message_with_config_proposal_id_and_origin(
                        &nav_chat.id,
                        &delivered_prompt,
                        effective_attachments,
                        false,
                        Vec::new(),
                        None,
                        None,
                        Some(message_id.clone()),
                        None,
                    )
                    .map_err(super::engine_rpc_error)?;
            }
            _ => {
                let config = nav_chat.config.clone();
                let harness = config
                    .as_ref()
                    .map(|c| c.harness)
                    .unwrap_or_else(|| self.doc_host.harness_for(&nav_chat.id));
                let cwd = nav_chat
                    .cwd
                    .clone()
                    .filter(|c| !c.trim().is_empty())
                    .or_else(|| {
                        nav_chat
                            .space_id
                            .as_deref()
                            .and_then(|sid| self.workspace.space(sid).ok().flatten())
                            .map(|s| s.path)
                    })
                    .unwrap_or_else(|| "~".into());
                let request = cielon_proto::RunRequest {
                    mcp: None,
                    prompt: delivered_prompt,
                    harness: Some(harness),
                    model: config.as_ref().and_then(|c| c.model.clone()),
                    reasoning: config.as_ref().and_then(|c| c.reasoning),
                    model_options: config
                        .as_ref()
                        .map(|c| c.model_options.clone())
                        .unwrap_or_default(),
                    cwd,
                    sandbox: config
                        .as_ref()
                        .map(|c| c.sandbox)
                        .unwrap_or(SandboxLevel::WorkspaceWrite),
                    auto_approve: false,
                    access: config.as_ref().map(|c| c.access).unwrap_or_default(),
                    plan: config.as_ref().is_some_and(|c| c.plan),
                    code_mode: false,
                    zeron_mcp_only: false,
                    resume: None,
                    attachments: effective_attachments,
                    worktree: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                    system_instructions: None,
                    disable_native_subagents: false,
                };
                self.doc_host
                    .queue_command(
                        &nav_chat.id,
                        cielon_doc::SessionCommandPayload::Run {
                            request,
                            message_id: message_id.clone(),
                        },
                    )
                    .map_err(super::engine_rpc_error)?;
            }
        }

        if p.record_in_subagent {
            let nav_link = cielon_proto::fleet_mentions::navigator_mention_link(&nav_chat.id, None)
                .unwrap_or_else(|| "@navigator".to_string());
            let original = p.text.trim();
            let breadcrumb = if original.is_empty() {
                format!("Sent to {nav_link}")
            } else {
                format!("Sent to {nav_link}: {original}")
            };
            self.doc_host
                .queue_command(
                    &from_chat.id,
                    cielon_doc::SessionCommandPayload::PostMessage {
                        text: breadcrumb,
                        message_id: uuid::Uuid::new_v4().to_string(),
                        mentions: Vec::new(),
                    },
                )
                .map_err(super::engine_rpc_error)?;
        }

        let navigator_title = nav_chat
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("Navigator")
            .to_owned();
        Ok(json!({
            "navigatorChatId": nav_chat.id,
            "navigatorTitle": navigator_title,
            "messageId": message_id,
            "delivery": delivery,
        }))
    }

    async fn dispatch_fleet_role(&self, p: DispatchFleetRoleParams) -> Result<Value, RpcError> {
        let parent_chat_id = p.parent_chat_id.trim();
        if parent_chat_id.is_empty() {
            return Err(RpcError::BadParams("parentChatId is required".into()));
        }
        let role = p.role.trim().to_ascii_lowercase();
        if role.is_empty() {
            return Err(RpcError::BadParams("role is required".into()));
        }
        if p.prompt.trim().is_empty() && p.attachments.is_empty() && p.appshots.is_empty() {
            return Err(RpcError::BadParams("prompt is empty".into()));
        }

        let chats = self
            .workspace
            .read_chats()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let parent_chat = chats
            .iter()
            .find(|c| c.id == parent_chat_id)
            .cloned()
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {parent_chat_id}")))?;
        if parent_chat.parent_chat_id.is_some() && !parent_chat.is_navigator() {
            return Err(RpcError::Failed(
                "Cannot dispatch a Fleet role directly from a subagent chat; use RouteToNavigator instead."
                    .into(),
            ));
        }

        let store = self.navigator_store();
        let (nav_cfg, _) = resolve_crew_context(&chats, Some(&parent_chat.id));
        let eff = store.effective(nav_cfg);
        let preset = &eff.crew_preset;
        if !preset.is_known_role(&role) {
            return Err(RpcError::Failed(format!(
                "Unknown Fleet role '{role}' in fleet '{}'. Use a built-in role or declare it in your Fleet preset.",
                preset.name
            )));
        }
        let role_spec = preset.role_spec(&role);
        if role_spec.is_some_and(|spec| !spec.enabled) {
            return Err(RpcError::Failed(format!(
                "Fleet role '{role}' is disabled in fleet '{}'.",
                preset.name
            )));
        }
        let (mission_role, _) = MissionRole::parse_with_name(&role);
        let role_description = role_spec
            .map(|s| s.description.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| builtin_role_description(mission_role));

        let probed = self.probe_crew_harnesses().await;
        let (harness, model, reasoning) = select_fleet_role_target(
            preset,
            role_spec,
            &probed,
            parent_chat.config.as_ref(),
            self.doc_host.default_harness(),
        );

        let (parent_sandbox, parent_access) = match parent_chat.config.as_ref() {
            Some(cfg) => (cfg.sandbox, cfg.access),
            None => (SandboxLevel::WorkspaceWrite, AccessMode::AutoAcceptEdits),
        };
        let (sandbox, access) = if mission_role.is_read_only() {
            let ceiling_access = if parent_chat.is_navigator() {
                eff.resolve_worker_access(Some(&role), parent_access)
            } else {
                parent_access
            };
            let desired_access = role_spec
                .and_then(|s| s.worker_access)
                .map(|pol| pol.resolve(parent_access))
                .unwrap_or(AccessMode::Supervised);
            let (s, a, _) = cielon_proto::cap_access(
                (SandboxLevel::ReadOnly, desired_access),
                (SandboxLevel::ReadOnly, ceiling_access),
            );
            (s, a)
        } else if parent_chat.is_navigator() {
            let resolved_access = eff.resolve_worker_access(Some(&role), parent_access);
            let resolved_sandbox = if resolved_access.is_full_access() {
                SandboxLevel::DangerFullAccess
            } else {
                SandboxLevel::WorkspaceWrite
            };
            (resolved_sandbox, resolved_access)
        } else {
            let desired_access = role_spec
                .and_then(|s| s.worker_access)
                .map(|pol| pol.resolve(parent_access))
                .unwrap_or(parent_access);
            let (s, a, _) = cielon_proto::cap_access(
                (parent_sandbox, desired_access),
                (parent_sandbox, parent_access),
            );
            (s, a)
        };

        let child_config = ChatConfig {
            harness,
            model: model.clone(),
            reasoning,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox,
            access,
            plan: false,
        };

        let child_chat_id = uuid::Uuid::new_v4().to_string();
        let space_id = parent_chat.space_id.clone();
        let device_id = parent_chat.device_id.clone();
        let mut cwd = parent_chat
            .cwd
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                space_id
                    .as_deref()
                    .and_then(|sid| self.workspace.space(sid).ok().flatten())
                    .map(|s| s.path)
            });
        let mut branch = parent_chat.branch.clone().filter(|s| !s.trim().is_empty());

        let default_isolation = role_spec
            .map(|s| s.default_isolation)
            .unwrap_or_else(|| {
                if mission_role.is_read_only() {
                    TaskIsolation::Shared
                } else {
                    TaskIsolation::Auto
                }
            });
        let is_local_device = device_id == self.doc_host.device_id();
        let wants_worktree = if !mission_role.is_read_only() && is_local_device {
            match default_isolation {
                TaskIsolation::Worktree => {
                    self.record_pending_auto_writer(&parent_chat.id, &child_chat_id);
                    true
                }
                TaskIsolation::Auto => {
                    self.decide_auto_worktree_and_reserve(&parent_chat.id, &child_chat_id)
                }
                TaskIsolation::Shared | TaskIsolation::Cloud | TaskIsolation::Remote => false,
            }
        } else {
            false
        };

        let mut provisioned_worktree_id: Option<String> = None;
        let mut provisioned_worktree_path: Option<String> = None;
        if wants_worktree
            && let Some(repo_dir) = cwd.clone()
            && self.repos.is_repo(Path::new(&repo_dir)).await
        {
            let base_ref = match branch.clone() {
                Some(b) => b,
                None => self
                    .repos
                    .current_branch(Path::new(&repo_dir))
                    .await
                    .unwrap_or_else(|_| "HEAD".into()),
            };
            if let Ok((wt, managed_id)) = self
                .repos
                .create_navigator_worktree(Path::new(&repo_dir), &base_ref)
                .await
            {
                cwd = Some(wt.path.clone());
                branch = Some(wt.branch);
                provisioned_worktree_path = Some(wt.path);
                if let Some(id) = managed_id {
                    self.record_provisioned_worktree(&child_chat_id, &id);
                    provisioned_worktree_id = Some(id);
                }
            }
        }

        let title = p
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| default_fleet_role_title(&role, &p.prompt));

        if let Err(err) = self.workspace.create_chat_hosted_with_kind(
            &child_chat_id,
            space_id.as_deref(),
            Some(&device_id),
            None,
            Some(child_config.clone()),
            cwd.clone(),
            Some(parent_chat.id.clone()),
            Some(cielon_proto::ChildKind::Subagent),
            ChatKind::Standard,
            None,
        ) {
            self.clear_pending_auto_writer(&child_chat_id);
            if let Some(wt_id) = provisioned_worktree_id.as_deref() {
                self.take_provisioned_worktree(&child_chat_id, wt_id);
                let _ = self
                    .reclaim_navigator_worktree_by_id(
                        wt_id,
                        provisioned_worktree_path.as_deref().map(Path::new),
                    )
                    .await;
            }
            return Err(RpcError::Failed(err.to_string()));
        }
        if let Some(b) = branch.as_deref() {
            let _ = self.workspace.set_chat_branch(&child_chat_id, b);
        }
        let _ = self.workspace.rename_chat(&child_chat_id, &title);
        self.org_sync
            .register_share_child(&child_chat_id, &parent_chat.id, None);

        let prompt_body = p.prompt.trim();
        let role_header = if role_description.is_empty() {
            format!("[Fleet role: {role}]")
        } else {
            format!("[Fleet role: {role} — {role_description}]")
        };
        let composed_base = if prompt_body.is_empty() {
            role_header
        } else {
            format!("{role_header}\n\n{prompt_body}")
        };
        let (child_prompt, effective_attachments) =
            append_appshots_and_attachments(&composed_base, &p.attachments, &p.appshots);

        let message_id = uuid::Uuid::new_v4().to_string();
        let sessions = self
            .workspace
            .merged_sessions(&self.sessions.watch_sessions());
        let child_chat = match self.workspace.chat(&child_chat_id) {
            Ok(Some(chat)) => chat,
            Ok(None) => {
                self.clear_pending_auto_writer(&child_chat_id);
                let _ = self.workspace.set_chat_archived(&child_chat_id, true);
                if let Some(wt_id) = provisioned_worktree_id.as_deref() {
                    self.take_provisioned_worktree(&child_chat_id, wt_id);
                    let _ = self
                        .reclaim_navigator_worktree_by_id(
                            wt_id,
                            provisioned_worktree_path.as_deref().map(Path::new),
                        )
                        .await;
                }
                return Err(RpcError::Failed("newly created specialist chat missing".into()));
            }
            Err(e) => {
                self.clear_pending_auto_writer(&child_chat_id);
                let _ = self.workspace.set_chat_archived(&child_chat_id, true);
                if let Some(wt_id) = provisioned_worktree_id.as_deref() {
                    self.take_provisioned_worktree(&child_chat_id, wt_id);
                    let _ = self
                        .reclaim_navigator_worktree_by_id(
                            wt_id,
                            provisioned_worktree_path.as_deref().map(Path::new),
                        )
                        .await;
                }
                return Err(RpcError::Failed(e.to_string()));
            }
        };
        let new_task = crate::delegation::NewTask {
            parent_turn_id: crate::delegation::current_turn(&self.doc_host, &parent_chat.id),
            parent_chat_id: parent_chat.id.clone(),
            target_device_id: device_id.clone(),
            message_id: message_id.clone(),
            harness: child_config.harness,
            model: child_config.model.clone(),
            title: title.chars().take(120).collect(),
            mode: cielon_proto::DelegationMode::Async,
            completion_wake: cielon_proto::CompletionWake::Always,
            baseline: crate::delegation::baseline_of(&sessions, &child_chat),
            child_chat_id: child_chat_id.clone(),
        };
        let (guardrail_outcome, task) = match self.register_delegated_with_navigator_guardrails(
            &parent_chat.id,
            &child_chat_id,
            false,
            |awaiting_slot| {
                self.sessions
                    .delegations()
                    .register_with_slot(new_task, awaiting_slot)
                    .map_err(RpcError::Failed)
            },
        ) {
            Ok(res) => res,
            Err(err) => {
                self.clear_pending_auto_writer(&child_chat_id);
                let _ = self.workspace.set_chat_archived(&child_chat_id, true);
                if let Some(wt_id) = provisioned_worktree_id.as_deref() {
                    self.take_provisioned_worktree(&child_chat_id, wt_id);
                    let _ = self
                        .reclaim_navigator_worktree_by_id(
                            wt_id,
                            provisioned_worktree_path.as_deref().map(Path::new),
                        )
                        .await;
                }
                return Err(err);
            }
        };
        self.clear_pending_auto_writer(&child_chat_id);

        let request = cielon_proto::RunRequest {
            mcp: None,
            prompt: child_prompt,
            harness: Some(child_config.harness),
            model: child_config.model.clone(),
            reasoning: child_config.reasoning,
            model_options: Default::default(),
            cwd: cwd.unwrap_or_else(|| "~".into()),
            sandbox: child_config.sandbox,
            auto_approve: false,
            access: child_config.access,
            plan: false,
            code_mode: false,
            zeron_mcp_only: false,
            resume: None,
            attachments: effective_attachments,
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
        };
        let dispatch_result: Result<(), RpcError> = if guardrail_outcome.queued_for_slot {
            self.sessions
                .delegations()
                .attach_slot_command(
                    &parent_chat.id,
                    &task.task_id,
                    crate::delegation::QueuedSlotCommand {
                        child_chat_id: child_chat_id.clone(),
                        payload: cielon_doc::SessionCommandPayload::Run {
                            request,
                            message_id,
                        },
                        mission_owner_id: None,
                        mission_task_id: None,
                        is_reviewer: role == "reviewer",
                        origin_user_id: None,
                        origin_share_chat_id: None,
                    },
                )
                .map(|_| ())
                .map_err(RpcError::Failed)
        } else {
            self.doc_host
                .queue_command(
                    &child_chat_id,
                    cielon_doc::SessionCommandPayload::Run {
                        request,
                        message_id,
                    },
                )
                .map(|_| ())
                .map_err(super::engine_rpc_error)
        };
        if let Err(err) = dispatch_result {
            self.sessions
                .delegations()
                .discard(&parent_chat.id, &task.task_id);
            let _ = self.workspace.set_chat_archived(&child_chat_id, true);
            if let Some(wt_id) = provisioned_worktree_id.as_deref() {
                self.take_provisioned_worktree(&child_chat_id, wt_id);
                let _ = self
                    .reclaim_navigator_worktree_by_id(
                        wt_id,
                        provisioned_worktree_path.as_deref().map(Path::new),
                    )
                    .await;
            }
            return Err(err);
        }

        let role_link = cielon_proto::fleet_mentions::role_mention_link(&role, None)
            .unwrap_or_else(|| format!("@{role}"));
        let child_link = cielon_proto::chat_mentions::chat_mention_link(&child_chat_id, &title)
            .unwrap_or_else(|| title.clone());
        let breadcrumb = format!("Dispatched {role_link} → {child_link}");
        self.doc_host
            .queue_command(
                &parent_chat.id,
                cielon_doc::SessionCommandPayload::PostMessage {
                    text: breadcrumb,
                    message_id: uuid::Uuid::new_v4().to_string(),
                    mentions: Vec::new(),
                },
            )
            .map_err(super::engine_rpc_error)?;

        let mut reply = json!({
            "childChatId": child_chat_id,
            "taskId": task.task_id,
            "role": role,
            "harness": child_config.harness,
            "model": child_config.model,
            "title": title,
        });
        if guardrail_outcome.queued_for_slot {
            reply["queuedForSlot"] = json!(true);
        }
        Ok(reply)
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
    use cielon_proto::{CrewRoleSpec, HarnessId, ReviewRecord};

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
            default_isolation: cielon_proto::TaskIsolation::Auto,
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
                let mut u = cielon_proto::ChatUsage::default();
                u.models.insert(
                    "codex".into(),
                    cielon_proto::ApiUsage {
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
            default_isolation: cielon_proto::TaskIsolation::Worktree,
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
        let doc = cielon_doc::SessionDoc::init("chat-1").unwrap();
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
        let codex_only = cielon_proto::AgentAccountsSnapshot {
            accounts: vec![cielon_proto::AgentAccount {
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
                mode: cielon_proto::DelegationMode::Async,
                completion_wake: cielon_proto::CompletionWake::Always,
                baseline: cielon_proto::DelegationBaseline::default(),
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
                mode: cielon_proto::DelegationMode::Async,
                completion_wake: cielon_proto::CompletionWake::Always,
                baseline: cielon_proto::DelegationBaseline::default(),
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
        use cielon_rpc::RpcService;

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
            cielon_doc::SessionCommandPayload::Run {
                request: cielon_proto::RunRequest {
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
                cielon_proto::ApiUsage {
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

    #[test]
    fn select_fleet_role_target_prefers_connected_allowed_harness_and_falls_back_cleanly() {
        use cielon_proto::{AgentTarget, CrewRoleSpec, ExecutionTarget, ReasoningLevel};

        let make_probed =
            |id: HarnessId, connected: bool, headroom: HeadroomTier| ProbedCrewHarness {
                descriptor: crate::registry::HarnessDescriptor {
                    id,
                    name: id.as_str().into(),
                    installed: true,
                    can_install: false,
                    enabled: Some(true),
                    supports_steering: true,
                    steering_mode: cielon_proto::SteeringMode::StepBoundary,
                    reasoning_levels: vec![ReasoningLevel::High],
                    access_modes: vec![AccessMode::Supervised, AccessMode::AutoAcceptEdits],
                    supports_plan: false,
                    icon: None,
                    probe_inconclusive: false,
                    probe_retry_after_ms: None,
                },
                enabled: true,
                connected,
                headroom,
                headroom_note: None,
            };

        let preset = CrewPreset {
            id: "custom".into(),
            name: "Custom".into(),
            deny_harnesses: vec![HarnessId::Cursor],
            roles: vec![CrewRoleSpec {
                enabled: true,
                max_threads: None,
                worker_access: None,
                role: "ui-and-visual-specialist".into(),
                description: "UI specialist".into(),
                preferred: vec![
                    AgentTarget {
                        harness: HarnessId::Cursor,
                        model: Some("denied-model".into()),
                        reasoning: None,
                        target: ExecutionTarget::SameHost,
                    },
                    AgentTarget {
                        harness: HarnessId::Codex,
                        model: Some("gpt-6.3-astra".into()),
                        reasoning: Some(ReasoningLevel::High),
                        target: ExecutionTarget::SameHost,
                    },
                    AgentTarget {
                        harness: HarnessId::ClaudeCode,
                        model: Some("sonnet".into()),
                        reasoning: Some(ReasoningLevel::Medium),
                        target: ExecutionTarget::SameHost,
                    },
                ],
                default_isolation: TaskIsolation::Worktree,
            }],
            ..NavigatorSettings::default().resolve_preset(None)
        };
        let role_spec = preset.role_spec("ui-and-visual-specialist");
        let parent_cfg = ChatConfig {
            harness: HarnessId::ClaudeCode,
            model: Some("opus".into()),
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: AccessMode::AutoAcceptEdits,
            plan: false,
        };

        // Skips denied Cursor, picks connected Codex with preferred model + reasoning.
        let probed = vec![
            make_probed(HarnessId::Cursor, true, HeadroomTier::Healthy),
            make_probed(HarnessId::Codex, true, HeadroomTier::Healthy),
            make_probed(HarnessId::ClaudeCode, true, HeadroomTier::Healthy),
        ];
        assert_eq!(
            select_fleet_role_target(&preset, role_spec, &probed, Some(&parent_cfg), HarnessId::Mock),
            (
                HarnessId::Codex,
                Some("gpt-6.3-astra".into()),
                Some(ReasoningLevel::High)
            )
        );

        // When Codex is exhausted and ClaudeCode is healthy, prefers healthy ClaudeCode.
        let exhausted = vec![
            make_probed(HarnessId::Codex, true, HeadroomTier::Exhausted),
            make_probed(HarnessId::ClaudeCode, true, HeadroomTier::Healthy),
        ];
        assert_eq!(
            select_fleet_role_target(
                &preset,
                role_spec,
                &exhausted,
                Some(&parent_cfg),
                HarnessId::Mock
            ),
            (
                HarnessId::ClaudeCode,
                Some("sonnet".into()),
                Some(ReasoningLevel::Medium)
            )
        );

        // When no preferred harness is connected, falls back to parent_chat.config.
        let none_connected = vec![
            make_probed(HarnessId::Codex, false, HeadroomTier::Unknown),
            make_probed(HarnessId::ClaudeCode, false, HeadroomTier::Unknown),
        ];
        assert_eq!(
            select_fleet_role_target(
                &preset,
                role_spec,
                &none_connected,
                Some(&parent_cfg),
                HarnessId::Mock
            ),
            (
                HarnessId::ClaudeCode,
                Some("sonnet".into()),
                Some(ReasoningLevel::Medium)
            )
        );
    }

    #[tokio::test]
    async fn route_to_navigator_walks_to_ancestor_injects_role_directive_and_records_breadcrumb() {
        use cielon_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(crate::registry::HarnessRegistry::new());
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(dir.path()).unwrap(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();

        let cfg = ChatConfig {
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

        // Build hierarchy: nav-root (Navigator) -> mid-worker -> leaf-worker.
        core.workspace
            .create_chat_hosted_with_kind(
                "nav-root",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some("/repo/main".into()),
                None,
                None,
                ChatKind::Navigator,
                Some(NavigatorConfig::default()),
            )
            .unwrap();
        core.workspace
            .rename_chat("nav-root", "Mission Polish")
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "mid-worker",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some("/repo/mid".into()),
                Some("nav-root".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "leaf-worker",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some("/repo/wt-header".into()),
                Some("mid-worker".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .rename_chat("leaf-worker", "Header Pass")
            .unwrap();
        core.workspace
            .set_chat_branch("leaf-worker", "feat/header")
            .unwrap();

        // Root chat with no parent must fail with a clear error.
        let no_parent_err = rpc
            .handle(
                methods::ROUTE_TO_NAVIGATOR,
                json!({ "fromChatId": "nav-root", "text": "hello" }),
            )
            .await
            .err()
            .expect("root chat has no parent")
            .to_string();
        assert!(
            no_parent_err.contains("This chat has no parent Navigator"),
            "{no_parent_err}"
        );

        let nav_link =
            cielon_proto::fleet_mentions::navigator_mention_link("nav-root", None).unwrap();
        let role_link = cielon_proto::fleet_mentions::role_mention_link(
            "ui-and-visual-specialist",
            Some("visual"),
        )
        .unwrap();
        let user_text = format!("{nav_link} please ask {role_link} to align the navbar");

        let RpcReply::Value(reply) = rpc
            .handle(
                methods::ROUTE_TO_NAVIGATOR,
                json!({
                    "fromChatId": "leaf-worker",
                    "text": user_text,
                    "roleMentions": ["reviewer", "ui-and-visual-specialist"],
                    "recordInSubagent": true
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(reply["navigatorChatId"], "nav-root");
        assert_eq!(reply["navigatorTitle"], "Mission Polish");
        assert_eq!(reply["delivery"], "run");
        assert!(reply["messageId"].as_str().is_some_and(|s| !s.is_empty()));

        // Verify Navigator received Run command with context header, clean prose, and Fleet directive.
        let nav_cmds = core
            .doc_host
            .open("nav-root")
            .unwrap()
            .doc()
            .read_commands()
            .unwrap();
        assert_eq!(nav_cmds.len(), 1);
        let cielon_doc::SessionCommandPayload::Run { request, .. } = &nav_cmds[0].payload else {
            panic!("expected Run command on Navigator, got {:?}", nav_cmds[0].payload);
        };
        assert!(
            request.prompt.starts_with(
                "[From subagent [Header Pass](zeron-chat:leaf-worker) | branch: feat/header | cwd: /repo/wt-header]\n\n"
            ),
            "{}",
            request.prompt
        );
        assert!(
            request.prompt.contains(&format!("please ask {role_link} to align the navbar")),
            "{}",
            request.prompt
        );
        assert!(
            !request.prompt.contains(&nav_link),
            "redundant leading navigator link should be stripped: {}",
            request.prompt
        );
        assert!(
            request.prompt.contains(
                "[User Fleet directive: dispatch role(s) `reviewer`, `ui-and-visual-specialist` on the Mission Board for this request (referencing subagent leaf-worker / its branch/worktree if applicable).]"
            ),
            "{}",
            request.prompt
        );

        // Verify subagent received ONLY a PostMessage breadcrumb (human_only, no Run wake).
        let leaf_handle = core.doc_host.open("leaf-worker").unwrap();
        let leaf_cmds = leaf_handle.doc().read_commands().unwrap();
        assert_eq!(leaf_cmds.len(), 1);
        let cielon_doc::SessionCommandPayload::PostMessage { text, .. } = &leaf_cmds[0].payload
        else {
            panic!(
                "expected PostMessage breadcrumb on subagent, got {:?}",
                leaf_cmds[0].payload
            );
        };
        assert!(
            text.starts_with(&format!("Sent to {nav_link}:")),
            "breadcrumb should reference navigator: {text}"
        );
        core.doc_host.drain_commands(&leaf_handle).await;
        let leaf_entries = leaf_handle.doc().read_entries().unwrap();
        assert!(
            leaf_entries.iter().any(|e| {
                e.human_only
                    && e.parts.iter().any(|p| {
                        matches!(p, cielon_doc::MessagePart::Text { text, .. } if text.contains(&nav_link))
                    })
            }),
            "human_only breadcrumb entry must be recorded: {leaf_entries:?}"
        );
        assert!(
            !core.sessions.turn_in_flight("leaf-worker"),
            "breadcrumb must NOT wake/run the subagent"
        );

        // When Navigator is running and unsteerable, delivery switches to "queue".
        core.sessions
            .seed_status("nav-root", cielon_proto::SessionStatus::Working);
        let RpcReply::Value(queued_reply) = rpc
            .handle(
                methods::ROUTE_TO_NAVIGATOR,
                json!({
                    "fromChatId": "leaf-worker",
                    "text": "second ping while busy",
                    "recordInSubagent": false
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(queued_reply["delivery"], "queue");
        let nav_queue = core
            .doc_host
            .open("nav-root")
            .unwrap()
            .doc()
            .read_queue()
            .unwrap();
        assert_eq!(nav_queue.len(), 1);
        assert!(nav_queue[0].text.contains("second ping while busy"));

        core.shutdown().await;
    }

    #[tokio::test]
    async fn dispatch_fleet_role_spawns_custom_specialist_registers_task_and_writes_breadcrumb() {
        use cielon_proto::{AgentTarget, CrewRoleSpec, ExecutionTarget, ReasoningLevel};
        use cielon_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let repo_dir = dir.path().join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let run_git = |cwd: &Path, args: &[&str]| {
            let out = Command::new("git")
                .current_dir(cwd)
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
        std::fs::write(repo_dir.join("README.md"), "# Test\n").unwrap();
        run_git(&repo_dir, &["add", "."]);
        run_git(&repo_dir, &["commit", "-m", "init"]);

        let engine_dir = dir.path().join("engine");
        std::fs::create_dir_all(&engine_dir).unwrap();
        let registry = Arc::new(crate::registry::HarnessRegistry::new());
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(&engine_dir).unwrap(),
            registry,
            HarnessId::Codex,
            None,
        )
        .unwrap();

        // Install a Fleet Preset with custom role `ui-and-visual-specialist` and a disabled role.
        let nav_store = core.sessions.navigator().unwrap();
        let mut settings = nav_store.settings();
        let mut preset = settings.resolve_preset(None);
        preset.id = "studio-fleet".into();
        preset.name = "Studio Fleet".into();
        preset.roles.push(CrewRoleSpec {
            enabled: true,
            max_threads: None,
            worker_access: None,
            role: "ui-and-visual-specialist".into(),
            description: "Polishes layout, spacing, and visual hierarchy.".into(),
            preferred: vec![AgentTarget {
                harness: HarnessId::Codex,
                model: Some("gpt-6.3-astra".into()),
                reasoning: Some(ReasoningLevel::High),
                target: ExecutionTarget::SameHost,
            }],
            default_isolation: TaskIsolation::Worktree,
        });
        preset.roles.push(CrewRoleSpec {
            enabled: false,
            max_threads: None,
            worker_access: None,
            role: "disabled-specialist".into(),
            description: "Disabled".into(),
            preferred: Vec::new(),
            default_isolation: TaskIsolation::Shared,
        });
        settings.presets.push(preset);
        settings.default_crew_preset_id = "studio-fleet".into();
        nav_store.set_settings(settings).unwrap();

        let parent_cfg = ChatConfig {
            harness: HarnessId::Codex,
            model: Some("gpt-5".into()),
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: AccessMode::AutoAcceptEdits,
            plan: false,
        };
        core.workspace
            .create_chat(
                "parent-regular",
                None,
                Some(&core.device_id),
                Some(parent_cfg),
                Some(repo_dir.to_string_lossy().into_owned()),
            )
            .unwrap();

        let rpc = core.rpc_service();

        // Dispatch custom specialist from regular chat.
        let RpcReply::Value(reply) = rpc
            .handle(
                methods::DISPATCH_FLEET_ROLE,
                json!({
                    "parentChatId": "parent-regular",
                    "role": "ui-and-visual-specialist",
                    "prompt": "fix the header alignment"
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        let child_id = reply["childChatId"].as_str().unwrap().to_owned();
        let task_id = reply["taskId"].as_str().unwrap().to_owned();
        assert_eq!(reply["role"], "ui-and-visual-specialist");
        assert_eq!(reply["harness"], "codex");
        assert_eq!(reply["model"], "gpt-6.3-astra");
        assert_eq!(
            reply["title"],
            "UI & Visual Specialist: fix the header alignment"
        );

        // Child chat exists as Subagent with isolated worktree + configured harness/model/reasoning.
        let child = core.workspace.chat(&child_id).unwrap().unwrap();
        assert_eq!(child.parent_chat_id.as_deref(), Some("parent-regular"));
        assert_eq!(child.child_kind, Some(cielon_proto::ChildKind::Subagent));
        let child_cfg = child.config.as_ref().unwrap();
        assert_eq!(child_cfg.harness, HarnessId::Codex);
        assert_eq!(child_cfg.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(child_cfg.reasoning, Some(ReasoningLevel::High));
        assert_eq!(child_cfg.sandbox, SandboxLevel::WorkspaceWrite);
        assert_eq!(child_cfg.access, AccessMode::AutoAcceptEdits);
        assert_ne!(
            child.cwd.as_deref(),
            Some(repo_dir.to_string_lossy().as_ref()),
            "worktree isolation must provision a distinct checkout"
        );

        // DelegatedTask registered with CompletionWake::Always.
        let delegated = core.sessions.delegations().of_parent("parent-regular");
        let task = delegated
            .iter()
            .find(|t| t.task_id == task_id)
            .expect("delegated task registered");
        assert_eq!(task.child_chat_id, child_id);
        assert_eq!(task.completion_wake, cielon_proto::CompletionWake::Always);

        // Child SessionDoc received Run command with role description header.
        let child_cmds = core
            .doc_host
            .open(&child_id)
            .unwrap()
            .doc()
            .read_commands()
            .unwrap();
        assert_eq!(child_cmds.len(), 1);
        let cielon_doc::SessionCommandPayload::Run { request, .. } = &child_cmds[0].payload else {
            panic!("expected Run command on child");
        };
        assert_eq!(
            request.prompt,
            "[Fleet role: ui-and-visual-specialist — Polishes layout, spacing, and visual hierarchy.]\n\nfix the header alignment"
        );

        // Parent SessionDoc received human_only PostMessage breadcrumb linking role & child chat.
        let parent_handle = core.doc_host.open("parent-regular").unwrap();
        let parent_cmds = parent_handle.doc().read_commands().unwrap();
        assert_eq!(parent_cmds.len(), 1);
        let cielon_doc::SessionCommandPayload::PostMessage { text, .. } = &parent_cmds[0].payload
        else {
            panic!("expected PostMessage breadcrumb in parent");
        };
        assert!(
            text.contains("[@ui-and-visual-specialist](zeron-role:ui-and-visual-specialist)")
                && text.contains(&format!("(zeron-chat:{child_id})")),
            "{text}"
        );
        core.doc_host.drain_commands(&parent_handle).await;
        let parent_entries = parent_handle.doc().read_entries().unwrap();
        assert!(
            parent_entries.iter().any(|e| {
                e.human_only
                    && e.parts.iter().any(|p| {
                        matches!(p, cielon_doc::MessagePart::Text { text, .. } if text.contains(&child_id))
                    })
            }),
            "human_only breadcrumb must be recorded in parent"
        );

        // Read-only role stays ReadOnly + Supervised and reuses parent cwd (no worktree).
        let RpcReply::Value(rev_reply) = rpc
            .handle(
                methods::DISPATCH_FLEET_ROLE,
                json!({
                    "parentChatId": "parent-regular",
                    "role": "reviewer",
                    "prompt": "check edge cases"
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        let rev_id = rev_reply["childChatId"].as_str().unwrap();
        let rev_chat = core.workspace.chat(rev_id).unwrap().unwrap();
        let rev_cfg = rev_chat.config.as_ref().unwrap();
        assert_eq!(rev_cfg.sandbox, SandboxLevel::ReadOnly);
        assert_eq!(rev_cfg.access, AccessMode::Supervised);
        assert_eq!(
            rev_chat.cwd.as_deref(),
            Some(repo_dir.to_string_lossy().as_ref()),
            "read-only reviewer must share parent checkout"
        );

        // Reject unknown role, disabled role, and non-Navigator subagent caller.
        let unknown_err = rpc
            .handle(
                methods::DISPATCH_FLEET_ROLE,
                json!({ "parentChatId": "parent-regular", "role": "does-not-exist", "prompt": "hi" }),
            )
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(unknown_err.contains("Unknown Fleet role"), "{unknown_err}");

        let disabled_err = rpc
            .handle(
                methods::DISPATCH_FLEET_ROLE,
                json!({ "parentChatId": "parent-regular", "role": "disabled-specialist", "prompt": "hi" }),
            )
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(disabled_err.contains("disabled"), "{disabled_err}");

        let subagent_err = rpc
            .handle(
                methods::DISPATCH_FLEET_ROLE,
                json!({ "parentChatId": child_id, "role": "reviewer", "prompt": "hi" }),
            )
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(subagent_err.contains("RouteToNavigator"), "{subagent_err}");

        core.shutdown().await;
    }

    struct ParkedWorkerHarness {
        feeds: Mutex<std::collections::HashMap<String, tokio::sync::mpsc::UnboundedReceiver<cielon_proto::AgentEvent>>>,
    }

    #[async_trait::async_trait]
    impl cielon_harness::Harness for ParkedWorkerHarness {
        fn id(&self) -> HarnessId {
            HarnessId::Mock
        }
        fn display_name(&self) -> &str {
            "ParkedWorker"
        }
        fn supports_steering(&self) -> bool {
            true
        }
        fn steering_mode(&self) -> cielon_proto::SteeringMode {
            cielon_proto::SteeringMode::StepBoundary
        }
        fn reasoning_levels(&self) -> &[cielon_proto::ReasoningLevel] {
            &[cielon_proto::ReasoningLevel::Medium]
        }
        fn access_modes(&self) -> &[AccessMode] {
            &AccessMode::ALL
        }
        async fn models(
            &self,
        ) -> Result<Vec<cielon_proto::Model>, cielon_harness::HarnessError> {
            Ok(vec![])
        }
        async fn run(
            &self,
            request: cielon_proto::RunRequest,
            controls: cielon_harness::RunControls,
        ) -> Result<
            futures::stream::BoxStream<
                'static,
                Result<cielon_proto::AgentEvent, cielon_harness::HarnessError>,
            >,
            cielon_harness::HarnessError,
        > {
            let feed = self
                .feeds
                .lock()
                .unwrap()
                .remove(&request.cwd)
                .expect("ParkedWorkerHarness expects a feed keyed by cwd");
            let interrupt = controls.interrupt;
            Ok(futures::stream::unfold(
                (feed, interrupt),
                |(mut feed, interrupt)| async move {
                    tokio::select! {
                        biased;
                        _ = interrupt.cancelled() => None,
                        event = feed.recv() => event.map(|e| (Ok(e), (feed, interrupt))),
                    }
                },
            )
            .boxed())
        }
    }

    fn git_run_test(cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(cwd)
            .args(["-c", "core.hooksPath=/dev/null"])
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
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn test_worker_request(cwd: &Path) -> cielon_proto::RunRequest {
        cielon_proto::RunRequest {
            mcp: None,
            prompt: "implement task".into(),
            harness: Some(HarnessId::Mock),
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: cwd.to_string_lossy().into_owned(),
            sandbox: SandboxLevel::WorkspaceWrite,
            auto_approve: false,
            access: AccessMode::AutoAcceptEdits,
            plan: false,
            code_mode: false,
            zeron_mcp_only: false,
            attachments: Vec::new(),
            resume: None,
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
        }
    }

    #[tokio::test]
    async fn land_mission_task_stops_parked_worker_and_reports_hibernation_reason_when_deferred() {
        use cielon_proto::{AgentEvent, DoneStatus, SessionStatus};
        use cielon_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo_dir = root.join("repo");
        let trees_dir = root.join("trees");
        let wt1 = trees_dir.join("wt-land-1");
        let wt2 = trees_dir.join("wt-land-2");
        let engine_dir = root.join("engine");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&trees_dir).unwrap();
        std::fs::create_dir_all(&engine_dir).unwrap();

        git_run_test(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_dir.join("README.md"), "# Test\n").unwrap();
        git_run_test(&repo_dir, &["add", "."]);
        git_run_test(&repo_dir, &["commit", "-m", "init"]);
        let base_sha = git_run_test(&repo_dir, &["rev-parse", "HEAD"]);

        git_run_test(
            &repo_dir,
            &["worktree", "add", "-b", "feat/land-1", wt1.to_str().unwrap(), "main"],
        );
        std::fs::write(wt1.join("one.txt"), "one\n").unwrap();
        git_run_test(&wt1, &["add", "."]);
        git_run_test(&wt1, &["commit", "-m", "add one"]);
        let head1 = git_run_test(&wt1, &["rev-parse", "HEAD"]);

        git_run_test(
            &repo_dir,
            &["worktree", "add", "-b", "feat/land-2", wt2.to_str().unwrap(), "main"],
        );
        std::fs::write(wt2.join("two.txt"), "two\n").unwrap();
        git_run_test(&wt2, &["add", "."]);
        git_run_test(&wt2, &["commit", "-m", "add two"]);
        let head2 = git_run_test(&wt2, &["rev-parse", "HEAD"]);

        let (tx1, rx1) = tokio::sync::mpsc::unbounded_channel();
        let (tx2, rx2) = tokio::sync::mpsc::unbounded_channel();
        let mut feeds = std::collections::HashMap::new();
        feeds.insert(wt1.to_string_lossy().into_owned(), rx1);
        feeds.insert(wt2.to_string_lossy().into_owned(), rx2);
        let registry = Arc::new(crate::registry::HarnessRegistry::new());
        registry.register(Arc::new(ParkedWorkerHarness {
            feeds: Mutex::new(feeds),
        }));
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(&engine_dir).unwrap(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();

        core.repos
            .storage()
            .register_ephemeral(&repo_dir, &wt1, "feat/land-1", "main")
            .await
            .unwrap();
        core.repos
            .storage()
            .register_ephemeral(&repo_dir, &wt2, "feat/land-2", "main")
            .await
            .unwrap();

        let cfg = config(SandboxLevel::WorkspaceWrite);
        core.workspace
            .create_chat_hosted_with_kind(
                "nav-land",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(repo_dir.to_string_lossy().into_owned()),
                None,
                None,
                ChatKind::Navigator,
                Some(NavigatorConfig::default()),
            )
            .unwrap();
        for (cid, wt, branch) in [
            ("worker-land-1", &wt1, "feat/land-1"),
            ("worker-land-2", &wt2, "feat/land-2"),
        ] {
            core.workspace
                .create_chat_hosted(
                    cid,
                    None,
                    Some(&core.device_id),
                    None,
                    Some(cfg.clone()),
                    Some(wt.to_string_lossy().into_owned()),
                    Some("nav-land".into()),
                    Some(cielon_proto::ChildKind::Subagent),
                )
                .unwrap();
            core.workspace.set_chat_branch(cid, branch).unwrap();
        }

        // Park both workers in Idle while holding their worktree leases.
        for (cid, wt, tx) in [
            ("worker-land-1", &wt1, &tx1),
            ("worker-land-2", &wt2, &tx2),
        ] {
            core.sessions
                .dispatch(cid, HarnessId::Mock, test_worker_request(wt), None)
                .await
                .unwrap();
            tx.send(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "mock".into(),
                tools: vec![],
                cwd: wt.to_string_lossy().into_owned(),
                session_id: format!("sess-{cid}"),
                assistant_message_id: format!("a-{cid}"),
            })
            .unwrap();
            tx.send(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: Some("ok".into()),
                error: None,
                session_id: None,
            })
            .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    if core
                        .sessions
                        .session_status(cid)
                        .is_some_and(|s| s.status == SessionStatus::Idle)
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("worker parked in Idle");
            assert!(core.sessions.has_run(cid));
        }

        let board = MissionBoard {
            mission_id: "m-land".into(),
            status: MissionStatus::Active,
            tasks: vec![
                MissionTask {
                    id: "t1".into(),
                    title: "Task one".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worker_chat_id: Some("worker-land-1".into()),
                    worktree_path: Some(wt1.to_string_lossy().into_owned()),
                    branch: Some("feat/land-1".into()),
                    base_commit: Some(base_sha.clone()),
                    head_commit: Some(head1),
                    ..Default::default()
                },
                MissionTask {
                    id: "t2".into(),
                    title: "Task two".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worker_chat_id: Some("worker-land-2".into()),
                    worktree_path: Some(wt2.to_string_lossy().into_owned()),
                    branch: Some("feat/land-2".into()),
                    base_commit: Some(base_sha),
                    head_commit: Some(head2),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        core.doc_host.set_mission_board("nav-land", &board).unwrap();

        // Landing t1 stops its parked worker, releases the flock lease, and hibernates cleanly.
        let RpcReply::Value(reply1) = rpc
            .handle(
                methods::LAND_MISSION_TASK,
                json!({
                    "chatId": "nav-land",
                    "taskId": "t1",
                    "skipReviewCheck": true,
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(reply1["status"], "landed", "{reply1}");
        assert_eq!(reply1["hibernated"], true, "{reply1}");
        assert!(
            reply1.get("hibernationReason").is_none(),
            "successful hibernation should omit hibernationReason: {reply1}"
        );
        assert!(!core.sessions.has_run("worker-land-1"));
        assert!(!wt1.exists(), "hibernated worktree wt1 should be removed");

        // Holding an external lease on wt2 defers hibernation and reports hibernationReason.
        let external_lease = core.repos.storage().for_path(&wt2, false).await.unwrap();
        let RpcReply::Value(reply2) = rpc
            .handle(
                methods::LAND_MISSION_TASK,
                json!({
                    "chatId": "nav-land",
                    "taskId": "t2",
                    "skipReviewCheck": true,
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(reply2["status"], "landed", "{reply2}");
        assert_eq!(reply2["hibernated"], false, "{reply2}");
        assert_eq!(
            reply2["hibernationReason"],
            "worktree lease still active or not tracked (deferred)",
            "{reply2}"
        );
        assert!(
            !core.sessions.has_run("worker-land-2"),
            "worker-land-2 should still be stopped even when another lease defers hibernation"
        );
        assert!(
            wt2.exists(),
            "wt2 must remain intact while external lease is held"
        );
        drop(external_lease);

        core.shutdown().await;
    }

    #[tokio::test]
    async fn discard_mission_task_stops_parked_worker_and_reports_hibernation_reason_on_defer_or_error() {
        use cielon_proto::{AgentEvent, DoneStatus, SessionStatus};
        use cielon_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo_dir = root.join("repo");
        let trees_dir = root.join("trees");
        let wt_clean = trees_dir.join("wt-discard-clean");
        let wt_deferred = trees_dir.join("wt-discard-deferred");
        let wt_dirty = trees_dir.join("wt-discard-dirty");
        let engine_dir = root.join("engine");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&trees_dir).unwrap();
        std::fs::create_dir_all(&engine_dir).unwrap();

        git_run_test(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_dir.join("README.md"), "# Test\n").unwrap();
        git_run_test(&repo_dir, &["add", "."]);
        git_run_test(&repo_dir, &["commit", "-m", "init"]);

        for (wt, branch) in [
            (&wt_clean, "feat/discard-clean"),
            (&wt_deferred, "feat/discard-deferred"),
            (&wt_dirty, "feat/discard-dirty"),
        ] {
            git_run_test(
                &repo_dir,
                &["worktree", "add", "-b", branch, wt.to_str().unwrap(), "main"],
            );
        }
        // Leave an untracked file in wt_dirty so hibernate_ephemeral returns Err(...).
        std::fs::write(wt_dirty.join("untracked.txt"), "dirty\n").unwrap();

        let (tx_clean, rx_clean) = tokio::sync::mpsc::unbounded_channel();
        let mut feeds = std::collections::HashMap::new();
        feeds.insert(wt_clean.to_string_lossy().into_owned(), rx_clean);
        let registry = Arc::new(crate::registry::HarnessRegistry::new());
        registry.register(Arc::new(ParkedWorkerHarness {
            feeds: Mutex::new(feeds),
        }));
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(&engine_dir).unwrap(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();

        for (wt, branch) in [
            (&wt_clean, "feat/discard-clean"),
            (&wt_deferred, "feat/discard-deferred"),
            (&wt_dirty, "feat/discard-dirty"),
        ] {
            core.repos
                .storage()
                .register_ephemeral(&repo_dir, wt, branch, "main")
                .await
                .unwrap();
        }

        let cfg = config(SandboxLevel::WorkspaceWrite);
        core.workspace
            .create_chat_hosted_with_kind(
                "nav-discard",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(repo_dir.to_string_lossy().into_owned()),
                None,
                None,
                ChatKind::Navigator,
                Some(NavigatorConfig::default()),
            )
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "worker-discard-clean",
                None,
                Some(&core.device_id),
                None,
                Some(cfg),
                Some(wt_clean.to_string_lossy().into_owned()),
                Some("nav-discard".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();

        core.sessions
            .dispatch(
                "worker-discard-clean",
                HarnessId::Mock,
                test_worker_request(&wt_clean),
                None,
            )
            .await
            .unwrap();
        tx_clean
            .send(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "mock".into(),
                tools: vec![],
                cwd: wt_clean.to_string_lossy().into_owned(),
                session_id: "sess-discard-clean".into(),
                assistant_message_id: "a-discard-clean".into(),
            })
            .unwrap();
        tx_clean
            .send(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: Some("done".into()),
                error: None,
                session_id: None,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if core
                    .sessions
                    .session_status("worker-discard-clean")
                    .is_some_and(|s| s.status == SessionStatus::Idle)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("worker parked in Idle");
        assert!(core.sessions.has_run("worker-discard-clean"));

        let board = MissionBoard {
            mission_id: "m-discard".into(),
            status: MissionStatus::Active,
            tasks: vec![
                MissionTask {
                    id: "t-clean".into(),
                    title: "Clean discard".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worker_chat_id: Some("worker-discard-clean".into()),
                    worktree_path: Some(wt_clean.to_string_lossy().into_owned()),
                    branch: Some("feat/discard-clean".into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "t-deferred".into(),
                    title: "Deferred discard".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worktree_path: Some(wt_deferred.to_string_lossy().into_owned()),
                    branch: Some("feat/discard-deferred".into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "t-dirty".into(),
                    title: "Dirty discard".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worktree_path: Some(wt_dirty.to_string_lossy().into_owned()),
                    branch: Some("feat/discard-dirty".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        core.doc_host
            .set_mission_board("nav-discard", &board)
            .unwrap();

        // 1. Parked worker stopped -> clean worktree hibernated.
        let RpcReply::Value(reply_clean) = rpc
            .handle(
                methods::DISCARD_MISSION_TASK,
                json!({
                    "chatId": "nav-discard",
                    "taskId": "t-clean",
                    "reason": "no longer needed",
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(reply_clean["ok"], true, "{reply_clean}");
        assert_eq!(reply_clean["hibernated"], true, "{reply_clean}");
        assert!(reply_clean.get("hibernationReason").is_none(), "{reply_clean}");
        assert!(!core.sessions.has_run("worker-discard-clean"));
        assert!(!wt_clean.exists());

        // 2. External lease held -> deferred hibernation with clear hibernationReason.
        let external_lease = core
            .repos
            .storage()
            .for_path(&wt_deferred, false)
            .await
            .unwrap();
        let RpcReply::Value(reply_deferred) = rpc
            .handle(
                methods::DISCARD_MISSION_TASK,
                json!({
                    "chatId": "nav-discard",
                    "taskId": "t-deferred",
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(reply_deferred["ok"], true, "{reply_deferred}");
        assert_eq!(reply_deferred["hibernated"], false, "{reply_deferred}");
        assert_eq!(
            reply_deferred["hibernationReason"],
            "worktree lease still active or not tracked (deferred)",
            "{reply_deferred}"
        );
        assert!(wt_deferred.exists());
        drop(external_lease);

        // 3. Dirty worktree -> hibernation returns Err -> surfaced in hibernationReason without force-deleting.
        let RpcReply::Value(reply_dirty) = rpc
            .handle(
                methods::DISCARD_MISSION_TASK,
                json!({
                    "chatId": "nav-discard",
                    "taskId": "t-dirty",
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(reply_dirty["ok"], true, "{reply_dirty}");
        assert_eq!(reply_dirty["hibernated"], false, "{reply_dirty}");
        let err_reason = reply_dirty["hibernationReason"]
            .as_str()
            .expect("dirty worktree must report hibernationReason");
        assert!(
            err_reason.contains("Modified or untracked files")
                || err_reason.contains("Modified, untracked or ignored files"),
            "unexpected hibernationReason: {err_reason}"
        );
        assert!(wt_dirty.exists(), "dirty worktree must never be force-deleted");

        core.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pooled_worktree_multi_wave_land_reuse_restore_and_rollback_reclaim() {
        use cielon_proto::{AgentEvent, DoneStatus, SessionStatus};
        use cielon_rpc::RpcService;
        use std::collections::VecDeque;

        struct QueueParkedHarness {
            feeds: Mutex<
                std::collections::HashMap<
                    String,
                    VecDeque<tokio::sync::mpsc::UnboundedReceiver<AgentEvent>>,
                >,
            >,
        }

        #[async_trait::async_trait]
        impl cielon_harness::Harness for QueueParkedHarness {
            fn id(&self) -> HarnessId {
                HarnessId::Mock
            }
            fn display_name(&self) -> &str {
                "QueueParked"
            }
            fn supports_steering(&self) -> bool {
                true
            }
            fn steering_mode(&self) -> cielon_proto::SteeringMode {
                cielon_proto::SteeringMode::StepBoundary
            }
            fn reasoning_levels(&self) -> &[cielon_proto::ReasoningLevel] {
                &[cielon_proto::ReasoningLevel::Medium]
            }
            fn access_modes(&self) -> &[AccessMode] {
                &AccessMode::ALL
            }
            async fn models(
                &self,
            ) -> Result<Vec<cielon_proto::Model>, cielon_harness::HarnessError> {
                Ok(vec![])
            }
            async fn run(
                &self,
                request: cielon_proto::RunRequest,
                controls: cielon_harness::RunControls,
            ) -> Result<
                futures::stream::BoxStream<
                    'static,
                    Result<AgentEvent, cielon_harness::HarnessError>,
                >,
                cielon_harness::HarnessError,
            > {
                let feed = self
                    .feeds
                    .lock()
                    .unwrap()
                    .get_mut(&request.cwd)
                    .and_then(VecDeque::pop_front)
                    .expect("QueueParkedHarness expects a queued feed for cwd");
                let interrupt = controls.interrupt;
                Ok(futures::stream::unfold(
                    (feed, interrupt),
                    |(mut feed, interrupt)| async move {
                        tokio::select! {
                            biased;
                            _ = interrupt.cancelled() => None,
                            event = feed.recv() => event.map(|e| (Ok(e), (feed, interrupt))),
                        }
                    },
                )
                .boxed())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo_dir = root.join("repo");
        let engine_dir = root.join("engine");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&engine_dir).unwrap();

        git_run_test(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_dir.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(repo_dir.join("README.md"), "# Pool E2E\n").unwrap();
        std::fs::create_dir_all(repo_dir.join("crates/demo")).unwrap();
        std::fs::write(repo_dir.join("crates/demo/lib.rs"), "// demo\n").unwrap();
        git_run_test(&repo_dir, &["add", "."]);
        git_run_test(&repo_dir, &["commit", "-m", "init"]);
        let base_sha = git_run_test(&repo_dir, &["rev-parse", "HEAD"]);

        let (tx_worker, rx_worker) = tokio::sync::mpsc::unbounded_channel();
        let (tx_reviewer, rx_reviewer) = tokio::sync::mpsc::unbounded_channel();
        let feeds = Arc::new(QueueParkedHarness {
            feeds: Mutex::new(std::collections::HashMap::new()),
        });
        let registry = Arc::new(crate::registry::HarnessRegistry::new());
        registry.register(feeds.clone());

        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(&engine_dir).unwrap(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();

        // (a) Task 1 provisions a pooled worktree (slot-1), edits a file, commits,
        // and creates a warm `target/` cache artifact.
        let (wt1, slot1_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        let slot1_id = slot1_id.expect("pooled slot must return slot_id");
        let slot1_path = PathBuf::from(&wt1.path);
        assert!(
            slot1_path.ends_with(".slots/slot-1"),
            "expected slot-1 path, got {}",
            slot1_path.display()
        );
        assert!(core.repos.storage().is_pool_slot(&slot1_path).unwrap());
        assert!(
            !checkout_overlaps_for_protection(&slot1_path, &repo_dir, Some(core.repos.storage())),
            "pooled slot must be distinct from Navigator target checkout"
        );
        assert!(
            checkout_overlaps_for_protection(
                &slot1_path,
                &slot1_path.join("crates/demo"),
                Some(core.repos.storage()),
            ),
            "pooled slot must overlap its own subdirectory for protection"
        );

        std::fs::write(slot1_path.join("feature_one.txt"), "wave-1\n").unwrap();
        git_run_test(&slot1_path, &["add", "feature_one.txt"]);
        git_run_test(&slot1_path, &["commit", "-m", "wave 1 feature"]);
        let head1 = git_run_test(&slot1_path, &["rev-parse", "HEAD"]);

        let cache_file = slot1_path.join("target/debug/warm.cache");
        std::fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
        std::fs::write(&cache_file, "warm-artifacts").unwrap();

        {
            let mut map = feeds.feeds.lock().unwrap();
            let q = map.entry(wt1.path.clone()).or_default();
            q.push_back(rx_worker);
            q.push_back(rx_reviewer);
        }

        let cfg = config(SandboxLevel::WorkspaceWrite);
        core.workspace
            .create_chat_hosted_with_kind(
                "nav-pool",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(repo_dir.to_string_lossy().into_owned()),
                None,
                None,
                ChatKind::Navigator,
                Some(NavigatorConfig::default()),
            )
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "worker-1",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(wt1.path.clone()),
                Some("nav-pool".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .set_chat_branch("worker-1", &wt1.branch)
            .unwrap();
        // Child chat inside a subdirectory of slot-1 with branch=None to verify subdir preservation.
        core.workspace
            .create_chat_hosted(
                "worker-1-sub",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(slot1_path.join("crates/demo").to_string_lossy().into_owned()),
                Some("worker-1".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();

        let board = MissionBoard {
            mission_id: "m-pool".into(),
            status: MissionStatus::Active,
            tasks: vec![MissionTask {
                id: "t1".into(),
                title: "Wave 1 task".into(),
                role: MissionRole::Implementer,
                isolation: TaskIsolation::Worktree,
                status: MissionTaskStatus::Running,
                worker_chat_id: Some("worker-1".into()),
                reviewer_chat_id: Some("reviewer-1".into()),
                worktree_id: Some(slot1_id.clone()),
                worktree_path: Some(wt1.path.clone()),
                branch: Some(wt1.branch.clone()),
                base_commit: Some(base_sha.clone()),
                head_commit: Some(head1.clone()),
                ..Default::default()
            }],
            ..Default::default()
        };
        core.doc_host.set_mission_board("nav-pool", &board).unwrap();

        // (b) A Reviewer reusing Task 1's worktree (`reuse_worktree_of`) sees the exact same slot-1 path.
        let board_for_reviewer = core.doc_host.mission_board("nav-pool").unwrap().unwrap();
        let t1_for_reviewer = board_for_reviewer.task("t1").unwrap();
        assert!(!t1_for_reviewer.worktree_hibernated);
        let reused_path = t1_for_reviewer.worktree_path.clone().unwrap();
        assert_eq!(reused_path, wt1.path);
        assert!(Path::new(&reused_path).join("feature_one.txt").exists());
        assert!(Path::new(&reused_path).join("target/debug/warm.cache").exists());

        core.workspace
            .create_chat_hosted(
                "reviewer-1",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(reused_path.clone()),
                Some("nav-pool".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .set_chat_branch("reviewer-1", &wt1.branch)
            .unwrap();

        // Park BOTH worker-1 and reviewer-1 in Idle while holding shared flock leases on slot-1.
        for (cid, tx) in [("worker-1", &tx_worker), ("reviewer-1", &tx_reviewer)] {
            core.sessions
                .dispatch(cid, HarnessId::Mock, test_worker_request(&slot1_path), None)
                .await
                .unwrap();
            tx.send(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "mock".into(),
                tools: vec![],
                cwd: wt1.path.clone(),
                session_id: format!("sess-{cid}"),
                assistant_message_id: format!("a-{cid}"),
            })
            .unwrap();
            tx.send(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: Some("ok".into()),
                error: None,
                session_id: None,
            })
            .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                loop {
                    if core
                        .sessions
                        .session_status(cid)
                        .is_some_and(|s| s.status == SessionStatus::Idle)
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("chat parked in Idle");
            assert!(core.sessions.has_run(cid));
        }

        // (c) land_mission_task stops parked worker & reviewer, merges into target checkout,
        // releases slot-1 cleanly (keeping target/ warm!), updates Task 1's worktree_path +
        // chat cwds to the sleeping virtual path, and marks worktree_hibernated = true.
        let RpcReply::Value(land_reply) = rpc
            .handle(
                methods::LAND_MISSION_TASK,
                json!({
                    "chatId": "nav-pool",
                    "taskId": "t1",
                    "skipReviewCheck": true,
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(land_reply["status"], "landed", "{land_reply}");
        assert_eq!(land_reply["hibernated"], true, "{land_reply}");
        assert!(land_reply.get("hibernationReason").is_none(), "{land_reply}");
        assert!(!core.sessions.has_run("worker-1"));
        assert!(!core.sessions.has_run("reviewer-1"));
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("feature_one.txt")).unwrap(),
            "wave-1\n"
        );
        assert!(slot1_path.exists(), "pooled slot-1 directory stays warm on disk");
        assert!(cache_file.exists(), "warm target/ cache must survive slot release");

        let board_after_land = core.doc_host.mission_board("nav-pool").unwrap().unwrap();
        let t1_after = board_after_land.task("t1").unwrap();
        assert!(t1_after.worktree_hibernated);
        let sleeping_path_1 = t1_after
            .worktree_path
            .clone()
            .expect("t1 must retain virtual sleeping path");
        assert_ne!(
            sleeping_path_1, wt1.path,
            "t1 worktree_path must rebind away from recycled slot-1"
        );
        assert!(
            !sleeping_path_1.contains(".slots"),
            "sleeping virtual path must live outside .slots: {sleeping_path_1}"
        );
        assert_ne!(
            t1_after.worktree_id.as_deref(),
            Some(slot1_id.as_str()),
            "t1 worktree_id must switch from pool slot id to sleeping entry id"
        );
        assert!(
            !Path::new(&sleeping_path_1).exists(),
            "virtual sleeping path should not exist until restored"
        );

        assert_eq!(
            core.workspace.chat("worker-1").unwrap().unwrap().cwd.as_deref(),
            Some(sleeping_path_1.as_str())
        );
        assert_eq!(
            core.workspace.chat("reviewer-1").unwrap().unwrap().cwd.as_deref(),
            Some(sleeping_path_1.as_str())
        );
        let expected_sub = Path::new(&sleeping_path_1)
            .join("crates/demo")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            core.workspace
                .chat("worker-1-sub")
                .unwrap()
                .unwrap()
                .cwd
                .as_deref(),
            Some(expected_sub.as_str())
        );

        // (d) Task 2 immediately acquires and reuses slot-1 at the EXACT same canonical path
        // with target/ still present!
        let (wt2, slot2_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        assert_eq!(wt2.path, wt1.path, "Task 2 must reuse slot-1 at exact canonical path");
        assert_eq!(slot2_id.as_deref(), Some(slot1_id.as_str()));
        assert_ne!(wt2.branch, wt1.branch);
        assert!(
            Path::new(&wt2.path).join("target/debug/warm.cache").exists(),
            "warm target/ cache must still be present for Task 2"
        );
        std::fs::write(Path::new(&wt2.path).join("feature_two.txt"), "wave-2-wip\n").unwrap();

        // (e) Calling restore_mission_worktree on Task 1 restores Task 1's exact commit at its
        // virtual sleeping path WITHOUT disturbing Task 2 running in slot-1!
        let RpcReply::Value(restore_reply) = rpc
            .handle(
                methods::RESTORE_MISSION_WORKTREE,
                json!({
                    "chatId": "nav-pool",
                    "taskId": "t1",
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(restore_reply["ok"], true, "{restore_reply}");
        let restored_path = restore_reply["path"].as_str().unwrap().to_owned();
        assert_eq!(restored_path, sleeping_path_1);
        assert_ne!(restored_path, wt2.path);
        assert_eq!(
            git_run_test(Path::new(&restored_path), &["rev-parse", "HEAD"]),
            head1
        );
        assert!(Path::new(&restored_path).join("feature_one.txt").exists());
        assert!(!Path::new(&restored_path).join("feature_two.txt").exists());
        // Task 2 in slot-1 is completely undisturbed.
        assert_eq!(
            std::fs::read_to_string(Path::new(&wt2.path).join("feature_two.txt")).unwrap(),
            "wave-2-wip\n"
        );
        assert!(Path::new(&wt2.path).join("target/debug/warm.cache").exists());
        let board_after_restore = core.doc_host.mission_board("nav-pool").unwrap().unwrap();
        let t1_restored = board_after_restore.task("t1").unwrap();
        assert!(!t1_restored.worktree_hibernated);
        assert_eq!(
            t1_restored.worktree_path.as_deref(),
            Some(restored_path.as_str())
        );
        assert_eq!(
            core.workspace.chat("worker-1").unwrap().unwrap().cwd.as_deref(),
            Some(restored_path.as_str())
        );

        // (f) Guardrail rollback (`reclaim_pool_slot_by_id`) via rejected-chat archive cleanly
        // returns an unused slot (slot-2) to Available so the next task reuses it immediately.
        let (wt3, slot3_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        let slot3_id = slot3_id.expect("slot-2 id");
        assert!(
            Path::new(&wt3.path).ends_with(".slots/slot-2"),
            "while slot-1 is leased to Task 2, Task 3 should acquire slot-2: {}",
            wt3.path
        );
        core.workspace
            .create_chat_hosted(
                "worker-3-rejected",
                None,
                Some(&core.device_id),
                None,
                Some(cfg),
                Some(wt3.path.clone()),
                Some("nav-pool".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        rpc.record_provisioned_worktree("worker-3-rejected", &slot3_id);
        let RpcReply::Value(_) = rpc
            .handle(
                methods::MUTATE,
                json!({
                    "op": "setChatArchived",
                    "chatId": "worker-3-rejected",
                    "archived": true,
                    "reclaimWorktreeId": slot3_id,
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };

        let (wt4, slot4_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        assert_eq!(
            wt4.path, wt3.path,
            "reclaimed unused slot-2 must be immediately reused by the next dispatch"
        );
        assert_eq!(slot4_id.as_deref(), Some(slot3_id.as_str()));

        core.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn pooled_worktree_deferred_release_rebinds_cwds_and_discard_restore_archive_work() {
        use cielon_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo_dir = root.join("repo");
        let engine_dir = root.join("engine");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&engine_dir).unwrap();

        git_run_test(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_dir.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(repo_dir.join("sub")).unwrap();
        std::fs::write(repo_dir.join("sub/file.txt"), "base\n").unwrap();
        git_run_test(&repo_dir, &["add", "."]);
        git_run_test(&repo_dir, &["commit", "-m", "init"]);

        let registry = Arc::new(crate::registry::HarnessRegistry::new());
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(&engine_dir).unwrap(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let cfg = config(SandboxLevel::WorkspaceWrite);

        core.workspace
            .create_chat_hosted_with_kind(
                "nav-def",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(repo_dir.to_string_lossy().into_owned()),
                None,
                None,
                ChatKind::Navigator,
                Some(NavigatorConfig::default()),
            )
            .unwrap();

        // 1. Deferred PendingRelease on slot-1 -> background maintenance releases slot-1 and
        // DocHost::track_worktrees `rebind_slot` callback rebinds matching chats (preserving subdirs)
        // while leaving chats with a mismatched branch untouched.
        let (wt_def, slot_def_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        let slot_def_id = slot_def_id.unwrap();
        std::fs::write(Path::new(&wt_def.path).join("deferred.txt"), "wip\n").unwrap();
        git_run_test(Path::new(&wt_def.path), &["add", "deferred.txt"]);
        git_run_test(Path::new(&wt_def.path), &["commit", "-m", "deferred work"]);

        core.workspace
            .create_chat_hosted(
                "worker-def",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(wt_def.path.clone()),
                Some("nav-def".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .set_chat_branch("worker-def", &wt_def.branch)
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "subdir-def",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(Path::new(&wt_def.path).join("sub").to_string_lossy().into_owned()),
                Some("worker-def".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "other-branch-chat",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(wt_def.path.clone()),
                Some("nav-def".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .set_chat_branch("other-branch-chat", "cielon/unrelated-branch")
            .unwrap();

        // 2. Clean discard on slot-2 (immediate release + rebind) + recovery-copy restore rebind.
        let (wt_clean, slot_clean_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        let slot_clean_id = slot_clean_id.unwrap();
        std::fs::write(Path::new(&wt_clean.path).join("discarded.txt"), "discarded\n").unwrap();
        git_run_test(Path::new(&wt_clean.path), &["add", "discarded.txt"]);
        git_run_test(Path::new(&wt_clean.path), &["commit", "-m", "discarded commit"]);
        core.workspace
            .create_chat_hosted(
                "worker-clean",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(wt_clean.path.clone()),
                Some("nav-def".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .set_chat_branch("worker-clean", &wt_clean.branch)
            .unwrap();

        // 3. Dirty slot-3 -> discard quarantines slot without deleting untracked file.
        let (wt_dirty, slot_dirty_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        let slot_dirty_id = slot_dirty_id.unwrap();
        std::fs::write(Path::new(&wt_dirty.path).join("untracked.txt"), "keep me\n").unwrap();

        // 4. Landed task on slot-4 swept during Navigator archive.
        let (wt_sweep, slot_sweep_id) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        let slot_sweep_id = slot_sweep_id.unwrap();
        std::fs::write(Path::new(&wt_sweep.path).join("swept.txt"), "swept\n").unwrap();
        git_run_test(Path::new(&wt_sweep.path), &["add", "swept.txt"]);
        git_run_test(Path::new(&wt_sweep.path), &["commit", "-m", "swept commit"]);
        git_run_test(&repo_dir, &["merge", "--ff-only", &wt_sweep.branch]);
        core.workspace
            .create_chat_hosted(
                "worker-sweep",
                None,
                Some(&core.device_id),
                None,
                Some(cfg),
                Some(wt_sweep.path.clone()),
                Some("nav-def".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();
        core.workspace
            .set_chat_branch("worker-sweep", &wt_sweep.branch)
            .unwrap();

        let board = MissionBoard {
            mission_id: "m-def".into(),
            status: MissionStatus::Active,
            tasks: vec![
                MissionTask {
                    id: "t-def".into(),
                    title: "Deferred slot".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worker_chat_id: Some("worker-def".into()),
                    worktree_id: Some(slot_def_id.clone()),
                    worktree_path: Some(wt_def.path.clone()),
                    branch: Some(wt_def.branch.clone()),
                    ..Default::default()
                },
                MissionTask {
                    id: "t-clean".into(),
                    title: "Clean slot".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worker_chat_id: Some("worker-clean".into()),
                    worktree_id: Some(slot_clean_id),
                    worktree_path: Some(wt_clean.path.clone()),
                    branch: Some(wt_clean.branch.clone()),
                    ..Default::default()
                },
                MissionTask {
                    id: "t-dirty".into(),
                    title: "Dirty slot".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Running,
                    worktree_id: Some(slot_dirty_id),
                    worktree_path: Some(wt_dirty.path.clone()),
                    branch: Some(wt_dirty.branch.clone()),
                    ..Default::default()
                },
                MissionTask {
                    id: "t-sweep".into(),
                    title: "Archive swept slot".into(),
                    role: MissionRole::Implementer,
                    isolation: TaskIsolation::Worktree,
                    status: MissionTaskStatus::Landed,
                    worker_chat_id: Some("worker-sweep".into()),
                    worktree_id: Some(slot_sweep_id),
                    worktree_path: Some(wt_sweep.path.clone()),
                    branch: Some(wt_sweep.branch.clone()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        core.doc_host.set_mission_board("nav-def", &board).unwrap();

        // Hold an external shared lease on slot-1 so discard defers to PendingRelease.
        let external_lease = core
            .repos
            .storage()
            .for_path(Path::new(&wt_def.path), false)
            .await
            .unwrap();
        let RpcReply::Value(def_reply) = rpc
            .handle(
                methods::DISCARD_MISSION_TASK,
                json!({ "chatId": "nav-def", "taskId": "t-def" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(def_reply["ok"], true, "{def_reply}");
        assert_eq!(def_reply["hibernated"], false, "{def_reply}");
        assert_eq!(
            def_reply["hibernationReason"],
            "pooled worktree slot lease still active (deferred release)",
            "{def_reply}"
        );
        // Drop external lease -> Lease::drop wakes background maintenance (5s pending debounce).
        drop(external_lease);

        // Meanwhile test clean discard on slot-2.
        let RpcReply::Value(clean_reply) = rpc
            .handle(
                methods::DISCARD_MISSION_TASK,
                json!({ "chatId": "nav-def", "taskId": "t-clean" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(clean_reply["hibernated"], true, "{clean_reply}");
        let clean_sleeping = core
            .doc_host
            .mission_board("nav-def")
            .unwrap()
            .unwrap()
            .task("t-clean")
            .unwrap()
            .worktree_path
            .clone()
            .unwrap();
        assert_ne!(clean_sleeping, wt_clean.path);
        assert_eq!(
            core.workspace.chat("worker-clean").unwrap().unwrap().cwd.as_deref(),
            Some(clean_sleeping.as_str())
        );

        // Occupy `clean_sleeping` on disk so restore_mission_worktree must create a recovery copy
        // at a distinct path and update worker-clean's cwd to that new path!
        std::fs::create_dir_all(&clean_sleeping).unwrap();
        std::fs::write(Path::new(&clean_sleeping).join("blocker.txt"), "occupied").unwrap();
        let RpcReply::Value(rec_reply) = rpc
            .handle(
                methods::RESTORE_MISSION_WORKTREE,
                json!({ "chatId": "nav-def", "taskId": "t-clean" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        let recovered_path = rec_reply["path"].as_str().unwrap().to_owned();
        assert_ne!(recovered_path, clean_sleeping);
        assert!(Path::new(&recovered_path).join("discarded.txt").exists());
        assert_eq!(
            core.workspace.chat("worker-clean").unwrap().unwrap().cwd.as_deref(),
            Some(recovered_path.as_str()),
            "restore_mission_worktree must update worker_chat_id cwd when recovery moves path"
        );

        // Test dirty slot-3 quarantine on discard.
        let RpcReply::Value(dirty_reply) = rpc
            .handle(
                methods::DISCARD_MISSION_TASK,
                json!({ "chatId": "nav-def", "taskId": "t-dirty" }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(dirty_reply["hibernated"], false, "{dirty_reply}");
        assert!(
            dirty_reply["hibernationReason"]
                .as_str()
                .is_some_and(|s| s.contains("Modified or untracked files")),
            "{dirty_reply}"
        );
        assert!(Path::new(&wt_dirty.path).join("untracked.txt").exists());

        // Wait for background PendingRelease on slot-1 to complete and invoke rebind_slot!
        let rebound_def_cwd = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                if let Some(cwd) = core.workspace.chat("worker-def").unwrap().unwrap().cwd
                    && cwd != wt_def.path
                {
                    return cwd;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("background PendingRelease must invoke DocHost rebind_slot callback");
        assert!(
            !rebound_def_cwd.contains(".slots"),
            "deferred release should rebind worker-def to sleeping path: {rebound_def_cwd}"
        );
        let expected_def_sub = Path::new(&rebound_def_cwd)
            .join("sub")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            core.workspace.chat("subdir-def").unwrap().unwrap().cwd.as_deref(),
            Some(expected_def_sub.as_str()),
            "deferred release must preserve relative subdirectories"
        );
        assert_eq!(
            core.workspace
                .chat("other-branch-chat")
                .unwrap()
                .unwrap()
                .cwd
                .as_deref(),
            Some(wt_def.path.as_str()),
            "deferred release must not rebind chats on a different branch"
        );
        // Deferred PendingRelease must also update MissionBoard task `t-def` so a subsequent task
        // acquiring slot-1 cannot collide with `t-def`.
        let board_after_def = core.doc_host.mission_board("nav-def").unwrap().unwrap();
        let t_def_after = board_after_def.task("t-def").unwrap();
        assert!(
            t_def_after.worktree_hibernated,
            "deferred PendingRelease must set worktree_hibernated = true on MissionBoard task"
        );
        assert_eq!(
            t_def_after.worktree_path.as_deref(),
            Some(rebound_def_cwd.as_str()),
            "deferred PendingRelease must rebind MissionBoard task worktree_path away from slot"
        );
        assert_ne!(
            t_def_after.worktree_id.as_deref(),
            Some(slot_def_id.as_str()),
            "deferred PendingRelease must switch MissionBoard worktree_id to sleeping entry"
        );

        // Archive Navigator -> sweeps Landed pooled slot-4, rebinding board + worker-sweep.
        let RpcReply::Value(_) = rpc
            .handle(
                methods::MUTATE,
                json!({
                    "op": "setChatArchived",
                    "chatId": "nav-def",
                    "archived": true,
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        let board_after_archive = core.doc_host.mission_board("nav-def").unwrap().unwrap();
        let t_sweep = board_after_archive.task("t-sweep").unwrap();
        assert!(t_sweep.worktree_hibernated);
        let sweep_sleeping = t_sweep.worktree_path.as_deref().unwrap();
        assert_ne!(sweep_sleeping, wt_sweep.path.as_str());
        assert!(!sweep_sleeping.contains(".slots"));
        assert_eq!(
            core.workspace.chat("worker-sweep").unwrap().unwrap().cwd.as_deref(),
            Some(sweep_sleeping)
        );

        core.shutdown().await;
    }

    #[tokio::test]
    async fn discard_mission_task_cancels_awaiting_slot_delegation_so_it_cannot_promote() {
        use cielon_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo_dir = root.join("repo");
        let engine_dir = root.join("engine");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&engine_dir).unwrap();

        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(&engine_dir).unwrap(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();
        let cfg = config(SandboxLevel::WorkspaceWrite);

        core.workspace
            .create_chat_hosted_with_kind(
                "nav-await",
                None,
                Some(&core.device_id),
                None,
                Some(cfg.clone()),
                Some(repo_dir.to_string_lossy().into_owned()),
                None,
                None,
                ChatKind::Navigator,
                Some(NavigatorConfig::default()),
            )
            .unwrap();
        core.workspace
            .create_chat_hosted(
                "worker-await",
                None,
                Some(&core.device_id),
                None,
                Some(cfg),
                Some(repo_dir.to_string_lossy().into_owned()),
                Some("nav-await".into()),
                Some(cielon_proto::ChildKind::Subagent),
            )
            .unwrap();

        let task = core
            .sessions
            .delegations()
            .register_with_slot(
                crate::delegation::NewTask {
                    parent_chat_id: "nav-await".into(),
                    parent_turn_id: "t-nav".into(),
                    child_chat_id: "worker-await".into(),
                    target_device_id: core.device_id.clone(),
                    message_id: "m-await".into(),
                    harness: HarnessId::Mock,
                    model: None,
                    title: "Queued worker".into(),
                    mode: cielon_proto::DelegationMode::Async,
                    completion_wake: cielon_proto::CompletionWake::Always,
                    baseline: cielon_proto::DelegationBaseline::default(),
                },
                true,
            )
            .unwrap();
        assert!(
            core.sessions
                .delegations()
                .attach_slot_command(
                    "nav-await",
                    &task.task_id,
                    crate::delegation::QueuedSlotCommand {
                        child_chat_id: "worker-await".into(),
                        payload: cielon_doc::SessionCommandPayload::Run {
                            request: test_worker_request(&repo_dir),
                            message_id: "m-await".into(),
                        },
                        mission_owner_id: Some("nav-await".into()),
                        mission_task_id: Some("mt-await".into()),
                        is_reviewer: false,
                        origin_user_id: None,
                        origin_share_chat_id: None,
                    },
                )
                .unwrap()
        );

        let board = MissionBoard {
            mission_id: "m-await".into(),
            status: MissionStatus::Active,
            tasks: vec![MissionTask {
                id: "mt-await".into(),
                title: "Queued task".into(),
                role: MissionRole::Implementer,
                isolation: TaskIsolation::Shared,
                status: MissionTaskStatus::Planned,
                worker_chat_id: Some("worker-await".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        core.doc_host.set_mission_board("nav-await", &board).unwrap();

        let RpcReply::Value(reply) = rpc
            .handle(
                methods::DISCARD_MISSION_TASK,
                json!({
                    "chatId": "nav-await",
                    "taskId": "mt-await",
                    "reason": "cancelled before launch",
                }),
            )
            .await
            .unwrap()
        else {
            panic!("expected Value reply");
        };
        assert_eq!(reply["ok"], true, "{reply}");

        // The awaiting_slot delegation must be cancelled and its queued command dropped.
        let updated = core
            .sessions
            .delegations()
            .of_parent("nav-await")
            .into_iter()
            .find(|t| t.task_id == task.task_id)
            .expect("delegation record exists");
        assert_eq!(updated.status, cielon_proto::DelegatedStatus::Cancelled);
        assert!(!updated.awaiting_slot);
        assert!(
            core.sessions
                .delegations()
                .promote_slot_task(&task.task_id)
                .is_none(),
            "discarded mission task must never promote and launch later"
        );

        core.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dispatch_fleet_role_enforces_guardrails_and_cleans_up_child_and_worktree_on_rejection() {
        use cielon_rpc::RpcService;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo_dir = root.join("repo");
        let engine_dir = root.join("engine");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&engine_dir).unwrap();

        git_run_test(&repo_dir, &["init", "-b", "main"]);
        std::fs::write(repo_dir.join("README.md"), "# Fleet\n").unwrap();
        git_run_test(&repo_dir, &["add", "."]);
        git_run_test(&repo_dir, &["commit", "-m", "init"]);

        let registry = Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble_with_profile(
            crate::EngineProfile::local(&engine_dir).unwrap(),
            registry,
            HarnessId::Mock,
            None,
        )
        .unwrap();
        let rpc = core.rpc_service();

        // Set a hard soft-budget ceiling ($1.00) and record $2.00 spend on the Navigator so
        // Navigator guardrails reject new dispatches.
        let mut settings = core.navigator.settings();
        settings.soft_budget_usd = Some(1.0);
        core.navigator.set_settings(settings).unwrap();

        let cfg = config(SandboxLevel::WorkspaceWrite);
        core.workspace
            .create_chat_hosted_with_kind(
                "nav-fleet-guard",
                None,
                Some(&core.device_id),
                None,
                Some(cfg),
                Some(repo_dir.to_string_lossy().into_owned()),
                None,
                None,
                ChatKind::Navigator,
                Some(NavigatorConfig::default()),
            )
            .unwrap();
        core.workspace
            .record_api_usage(
                "nav-fleet-guard",
                "mock-model",
                cielon_proto::ApiUsage {
                    input: 100,
                    output: 100,
                    cost_nanos: 2_000_000_000,
                    ..Default::default()
                },
            )
            .unwrap();

        // Dispatching a writer Fleet role ("implementer") allocates slot-1 BEFORE guardrail check,
        // hits the SoftBudget guardrail, and MUST archive the child chat AND reclaim slot-1!
        let err = rpc
            .handle(
                methods::DISPATCH_FLEET_ROLE,
                json!({
                    "parentChatId": "nav-fleet-guard",
                    "role": "implementer",
                    "prompt": "implement feature",
                }),
            )
            .await
            .err()
            .expect("SoftBudget guardrail must reject DISPATCH_FLEET_ROLE");
        assert!(
            err.to_string().contains("guardrail"),
            "unexpected error: {err}"
        );

        // Orphaned child chat must be archived (never left active).
        let children: Vec<_> = core
            .workspace
            .read_chats()
            .unwrap()
            .into_iter()
            .filter(|c| c.parent_chat_id.as_deref() == Some("nav-fleet-guard"))
            .collect();
        assert_eq!(children.len(), 1);
        assert!(
            children[0].archived,
            "failed DISPATCH_FLEET_ROLE must archive its orphaned child chat"
        );

        // Provisioned pool slot-1 must have been reclaimed so the next worktree immediately reuses slot-1!
        let (wt_next, _) = core
            .repos
            .create_navigator_worktree(&repo_dir, "main")
            .await
            .unwrap();
        assert!(
            Path::new(&wt_next.path).ends_with(".slots/slot-1"),
            "reclaimed slot-1 must be reused instead of leaking to slot-2: {}",
            wt_next.path
        );

        core.shutdown().await;
    }
}
