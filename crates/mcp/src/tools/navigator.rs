use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use cielon_proto::{
    CrewHarnessEligibility, HarnessId, MissionBoard, MissionRole, MissionStatus, MissionTask,
    MissionTaskStatus, ReviewRecord, ReviewVerdict, TaskIsolation,
};
use cielon_rpc::methods;

use super::{ToolDef, Tools, parse};

const MAX_BOARD_CAS_RETRIES: usize = 8;

fn is_mission_board_conflict(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.to_string().contains("MISSION_BOARD_CONFLICT"))
}

pub(super) struct BoundWorkerRollback {
    pub(super) task_id: String,
    pub(super) child_chat_id: String,
    pub(super) is_reviewer: bool,
    pub(super) previous: MissionTask,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReusedWorktree {
    pub(super) path: String,
    pub(super) worktree_id: Option<String>,
    pub(super) branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GitToplevel {
    Found(std::path::PathBuf),
    NotARepo,
    Indeterminate,
}

fn git_worktree_toplevel(dir: &std::path::Path) -> GitToplevel {
    let mut cmd = std::process::Command::new("git");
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
        .stdin(std::process::Stdio::null());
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
        return match std::path::Path::new(trimmed).canonicalize() {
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

/// Returns true when two canonicalized paths refer to the same checkout (or when
/// checkout identity is indeterminate and `fail_closed` is true). A nested Git
/// worktree (e.g. `/repo/.worktrees/wt1` inside `/repo`) has its own Git top-level
/// and is treated as distinct (`false`), whereas subdirectories or symlinks within
/// the same checkout return `true`.
pub(super) fn canonical_paths_same_checkout(
    ca: &std::path::Path,
    cb: &std::path::Path,
    fail_closed: bool,
) -> bool {
    if ca == cb {
        return true;
    }
    match (git_worktree_toplevel(ca), git_worktree_toplevel(cb)) {
        (GitToplevel::Found(ta), GitToplevel::Found(tb)) => ta == tb,
        (GitToplevel::NotARepo, GitToplevel::NotARepo) => ca.starts_with(cb) || cb.starts_with(ca),
        (GitToplevel::Indeterminate, _) | (_, GitToplevel::Indeterminate) => fail_closed,
        (GitToplevel::Found(ta), GitToplevel::NotARepo) => {
            ta.starts_with(cb) || cb.starts_with(&ta)
        }
        (GitToplevel::NotARepo, GitToplevel::Found(tb)) => {
            ca.starts_with(&tb) || tb.starts_with(ca)
        }
    }
}

/// Validates and extracts the worktree metadata referenced by `reuse_worktree_of`
/// BEFORE dispatch configuration or child-chat creation so missing tasks,
/// hibernated checkouts, pathless/non-existent checkouts, or paths pointing to the
/// Navigator's own checkout fail fast.
pub(super) fn resolve_reused_worktree(
    board: Option<&MissionBoard>,
    reuse_task_id: &str,
    navigator_cwds: &[&str],
) -> anyhow::Result<ReusedWorktree> {
    let reuse_id = reuse_task_id.trim();
    anyhow::ensure!(
        !reuse_id.is_empty(),
        "reuse_worktree_of must specify a non-empty mission task id"
    );
    let board = board.ok_or_else(|| {
        anyhow::anyhow!(
            "Cannot reuse worktree of task '{reuse_id}': no Mission Board exists for this chat"
        )
    })?;
    let prev = board.task(reuse_id).ok_or_else(|| {
        anyhow::anyhow!(
            "Cannot reuse worktree of task '{reuse_id}': task not found on the Mission Board"
        )
    })?;
    anyhow::ensure!(
        !prev.worktree_hibernated,
        "Cannot reuse worktree of task '{reuse_id}': its worktree is hibernated (restore it before reusing)"
    );
    let path = prev
        .worktree_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Cannot reuse worktree of task '{reuse_id}': task has no valid worktree path"
            )
        })?;
    let wt_canon = std::path::Path::new(path).canonicalize().map_err(|err| {
        anyhow::anyhow!(
            "Cannot reuse worktree of task '{reuse_id}': worktree path '{path}' does not exist or cannot be canonicalized ({err})"
        )
    })?;
    anyhow::ensure!(
        !navigator_cwds.is_empty(),
        "Cannot reuse worktree of task '{reuse_id}': Navigator checkout cwd is missing so distinctness cannot be verified"
    );
    for raw_nav_cwd in navigator_cwds {
        let nav_cwd = raw_nav_cwd.trim();
        anyhow::ensure!(
            !nav_cwd.is_empty(),
            "Cannot reuse worktree of task '{reuse_id}': Navigator checkout cwd is blank so distinctness cannot be verified"
        );
        let nav_canon = std::path::Path::new(nav_cwd).canonicalize().map_err(|err| {
            anyhow::anyhow!(
                "Cannot reuse worktree of task '{reuse_id}': cannot canonicalize Navigator checkout '{nav_cwd}' to verify distinctness ({err})"
            )
        })?;
        anyhow::ensure!(
            !canonical_paths_same_checkout(&wt_canon, &nav_canon, true),
            "Cannot reuse worktree of task '{reuse_id}': worktree path '{path}' points to the same checkout as Navigator cwd '{nav_cwd}'"
        );
    }
    Ok(ReusedWorktree {
        path: path.to_owned(),
        worktree_id: prev.worktree_id.clone(),
        branch: prev.branch.clone(),
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_bind_worker_to_mission(
    board: &mut MissionBoard,
    task_id: &str,
    role: Option<(MissionRole, Option<String>)>,
    worker_chat_id: &str,
    target_device_id: &str,
    harness: HarnessId,
    model: Option<String>,
    isolation: TaskIsolation,
    worktree_id: Option<String>,
    worktree_path: Option<String>,
    branch: Option<String>,
    base_commit: Option<String>,
    now: DateTime<Utc>,
) -> Option<BoundWorkerRollback> {
    let is_reviewer = role
        .as_ref()
        .is_some_and(|(r, _)| *r == MissionRole::Reviewer);
    let task = board.task_mut(task_id)?;
    let previous = task.clone();
    if is_reviewer {
        task.reviewer_chat_id = Some(worker_chat_id.to_string());
    } else {
        if let Some((role, role_name)) = role {
            task.role = role;
            task.role_name = role_name;
        }
        task.worker_chat_id = Some(worker_chat_id.to_string());
        task.target_device_id = Some(target_device_id.to_string());
        task.harness = Some(harness);
        task.model = model;
        task.isolation = isolation;
        if worktree_path.is_some() {
            task.worktree_id = worktree_id;
            task.worktree_path = worktree_path;
            task.branch = branch;
            task.base_commit = base_commit;
        } else {
            task.worktree_id = None;
            task.worktree_path = None;
            if matches!(isolation, TaskIsolation::Cloud | TaskIsolation::Remote) {
                task.branch = branch;
                task.base_commit = base_commit;
            } else {
                task.branch = None;
                task.base_commit = None;
            }
        }
        task.worktree_hibernated = false;
    }
    task.updated_at = now;
    board.updated_at = now;
    Some(BoundWorkerRollback {
        task_id: task_id.to_string(),
        child_chat_id: worker_chat_id.to_string(),
        is_reviewer,
        previous,
    })
}

fn apply_commit_worker_dispatch(
    board: &mut MissionBoard,
    task_id: &str,
    child_chat_id: &str,
    is_reviewer: bool,
    now: DateTime<Utc>,
) -> bool {
    let Some(task) = board.task_mut(task_id) else {
        return false;
    };
    if is_reviewer {
        if task.reviewer_chat_id.as_deref() != Some(child_chat_id) {
            return false;
        }
        task.status = MissionTaskStatus::Reviewing;
    } else {
        if task.worker_chat_id.as_deref() != Some(child_chat_id) {
            return false;
        }
        task.attempts = task.attempts.saturating_add(1);
        task.status = MissionTaskStatus::Running;
        task.worktree_hibernated = false;
    }
    task.updated_at = now;
    board.updated_at = now;
    true
}

fn apply_rollback_worker_binding(
    board: &mut MissionBoard,
    rollback: &BoundWorkerRollback,
    now: DateTime<Utc>,
) -> bool {
    let Some(task) = board.task_mut(&rollback.task_id) else {
        return false;
    };
    if rollback.is_reviewer {
        if task.reviewer_chat_id.as_deref() != Some(rollback.child_chat_id.as_str()) {
            return false;
        }
        task.reviewer_chat_id = rollback.previous.reviewer_chat_id.clone();
    } else {
        if task.worker_chat_id.as_deref() != Some(rollback.child_chat_id.as_str()) {
            return false;
        }
        task.role = rollback.previous.role;
        task.role_name = rollback.previous.role_name.clone();
        task.worker_chat_id = rollback.previous.worker_chat_id.clone();
        task.target_device_id = rollback.previous.target_device_id.clone();
        task.harness = rollback.previous.harness;
        task.model = rollback.previous.model.clone();
        task.isolation = rollback.previous.isolation;
        task.worktree_id = rollback.previous.worktree_id.clone();
        task.worktree_path = rollback.previous.worktree_path.clone();
        task.branch = rollback.previous.branch.clone();
        task.base_commit = rollback.previous.base_commit.clone();
        task.worktree_hibernated = rollback.previous.worktree_hibernated;
    }
    task.updated_at = now;
    board.updated_at = now;
    true
}

pub const LIST_CREW: &str = "list_crew";
pub const MISSION_PLAN: &str = "mission_plan";
pub const MISSION_UPDATE: &str = "mission_update";
pub const MISSION_LAND: &str = "mission_land";
pub const MISSION_DISCARD: &str = "mission_discard";
pub const MISSION_COMPLETE: &str = "mission_complete";

pub const NAMES: &[&str] = &[
    LIST_CREW,
    MISSION_PLAN,
    MISSION_UPDATE,
    MISSION_LAND,
    MISSION_DISCARD,
    MISSION_COMPLETE,
];

pub fn catalog() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: LIST_CREW,
            description: "Inspect the active Navigator Fleet Preset, role failover preferences, connected harnesses with live rate-limit headroom, Cloud availability, and active guardrail limits.",
            input_schema: json!({
                "type": "object",
                "properties": {}
            }),
        },
        ToolDef {
            name: MISSION_PLAN,
            description: "Create or update this chat's structured Mission Board (goal, wave, and tasks with roles, dependencies, and isolation hints). Idempotent by task id: existing worker links, worktrees, commits, and review records are preserved.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "goal": { "type": "string", "description": "High-level mission goal." },
                    "wave": { "type": "integer", "minimum": 1, "description": "Optional wave number (increments or keeps current when omitted)." },
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": "Stable short task slug (e.g. 'auth-refresh')." },
                                "title": { "type": "string" },
                                "role": { "type": "string", "description": "Built-in role ('implementer', 'reviewer', 'scout', 'tester', 'integrator') or any custom role slug defined in the active Fleet Preset (e.g. 'ui-and-visual-specialist')." },
                                "dependsOn": { "type": "array", "items": { "type": "string" } },
                                "isolation": { "type": "string", "enum": ["auto", "shared", "worktree", "cloud", "remote"] },
                                "maxAttempts": { "type": "integer", "minimum": 1, "maximum": 10 }
                            },
                            "required": ["id", "title"]
                        }
                    }
                },
                "required": ["goal", "tasks"]
            }),
        },
        ToolDef {
            name: MISSION_UPDATE,
            description: "Update a task on this chat's Mission Board (status, worker/reviewer links, headCommit, summary, error, or Reviewer verdict).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "Task id on the Mission Board." },
                    "status": { "type": "string", "enum": ["planned", "running", "awaitingInput", "reviewing", "fixRequested", "landing", "landed", "failed", "cancelled"] },
                    "worker_chat_id": { "type": "string" },
                    "reviewer_chat_id": { "type": "string" },
                    "branch": { "type": "string" },
                    "worktree_path": { "type": "string" },
                    "head_commit": { "type": "string" },
                    "summary": { "type": "string" },
                    "last_error": { "type": "string" },
                    "review": {
                        "type": "object",
                        "properties": {
                            "reviewer_chat_id": { "type": "string" },
                            "harness": { "type": "string" },
                            "commit_sha": { "type": "string" },
                            "verdict": { "type": "string", "enum": ["approved", "changesRequested"] },
                            "summary": { "type": "string" }
                        },
                        "required": ["reviewer_chat_id", "harness", "commit_sha", "verdict"]
                    }
                },
                "required": ["task_id"]
            }),
        },
        ToolDef {
            name: MISSION_LAND,
            description: "Land a verified worker task into the Navigator's target checkout/branch (supports same-host managed worktrees and remote/Cloud git bundle transfer). Enforces Reviewer gate when required, hibernates clean landed worktrees automatically (retaining recovery refs), and returns structured conflict info without dirtying the checkout if merge conflicts occur.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "Mission task id to land." },
                    "commit_message": { "type": "string", "description": "Optional commit message for the merge/squash commit." }
                },
                "required": ["task_id"]
            }),
        },
        ToolDef {
            name: MISSION_DISCARD,
            description: "Discard a superseded or cancelled worker task, interrupting its worker if running and immediately hibernating its worktree (retaining a Git recovery ref).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "Mission task id to discard." },
                    "reason": { "type": "string", "description": "Optional reason recorded on the board." }
                },
                "required": ["task_id"]
            }),
        },
        ToolDef {
            name: MISSION_COMPLETE,
            description: "Mark the active Mission Board completed with a concise final summary once all required tasks are verified and landed.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "summary": { "type": "string", "description": "Concise final mission summary (landed commits, checks passed, follow-ups)." }
                },
                "required": ["summary"]
            }),
        },
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanTaskInput {
    id: String,
    title: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    isolation: Option<TaskIsolation>,
    #[serde(default)]
    max_attempts: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MissionPlanArgs {
    goal: String,
    #[serde(default)]
    wave: Option<u32>,
    tasks: Vec<PlanTaskInput>,
}

#[derive(Deserialize)]
struct ReviewInput {
    reviewer_chat_id: String,
    harness: HarnessId,
    commit_sha: String,
    verdict: ReviewVerdict,
    #[serde(default)]
    summary: Option<String>,
}

#[derive(Deserialize)]
struct MissionUpdateArgs {
    task_id: String,
    #[serde(default)]
    status: Option<MissionTaskStatus>,
    #[serde(default)]
    worker_chat_id: Option<String>,
    #[serde(default)]
    reviewer_chat_id: Option<String>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    worktree_path: Option<String>,
    #[serde(default)]
    head_commit: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    last_error: Option<String>,
    #[serde(default)]
    review: Option<ReviewInput>,
}

#[derive(Deserialize)]
struct MissionLandArgs {
    task_id: String,
    #[serde(default)]
    commit_message: Option<String>,
}

#[derive(Deserialize)]
struct MissionDiscardArgs {
    task_id: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(Deserialize)]
struct MissionCompleteArgs {
    summary: String,
}

#[derive(Deserialize)]
struct BoardReply {
    board: Option<MissionBoard>,
}

impl Tools {
    pub(super) async fn navigator_tool(&self, name: &str, args: Value) -> Result<Value, String> {
        let res = match name {
            LIST_CREW => self.list_crew().await,
            MISSION_PLAN => self.mission_plan(parse(args)?).await,
            MISSION_UPDATE => self.mission_update(parse(args)?).await,
            MISSION_LAND => self.mission_land(parse(args)?).await,
            MISSION_DISCARD => self.mission_discard(parse(args)?).await,
            MISSION_COMPLETE => self.mission_complete(parse(args)?).await,
            other => Err(anyhow::anyhow!("unknown navigator tool: {other}")),
        };
        res.map_err(|e| format!("{e:#}"))
    }

    fn require_origin_chat(&self) -> anyhow::Result<String> {
        self.zeron
            .origin()
            .chat_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("Mission tools require a chat context"))
    }

    pub(super) async fn fetch_mission_board(
        &self,
        chat_id: &str,
    ) -> anyhow::Result<Option<MissionBoard>> {
        let raw = self
            .zeron
            .call(methods::GET_MISSION_BOARD, json!({ "chatId": chat_id }))
            .await?;
        let reply: BoardReply = serde_json::from_value(raw)?;
        Ok(reply.board)
    }

    pub(super) async fn save_mission_board_cas(
        &self,
        chat_id: &str,
        board: &MissionBoard,
        expected_updated_at: Option<DateTime<Utc>>,
        expect_absent: bool,
    ) -> anyhow::Result<Value> {
        let mut params = json!({ "chatId": chat_id, "board": board });
        if let Some(expected) = expected_updated_at {
            params["expectedUpdatedAt"] = json!(expected);
        } else if expect_absent {
            params["expectAbsent"] = json!(true);
        }
        self.zeron
            .call(methods::UPSERT_MISSION_BOARD, params)
            .await
    }

    async fn mutate_mission_board<T>(
        &self,
        chat_id: &str,
        mut transform: impl FnMut(Option<MissionBoard>) -> anyhow::Result<Option<(MissionBoard, T)>>,
    ) -> anyhow::Result<Option<(Value, T)>> {
        let board_lock = self.board_lock(chat_id);
        let _guard = board_lock.lock().await;
        for attempt in 0..MAX_BOARD_CAS_RETRIES {
            let existing = self.fetch_mission_board(chat_id).await?;
            let expected_updated_at = existing.as_ref().map(|b| b.updated_at);
            let expect_absent = existing.is_none();
            let Some((next, out)) = transform(existing)? else {
                return Ok(None);
            };
            match self
                .save_mission_board_cas(chat_id, &next, expected_updated_at, expect_absent)
                .await
            {
                Ok(reply) => return Ok(Some((reply, out))),
                Err(err)
                    if is_mission_board_conflict(&err) && attempt + 1 < MAX_BOARD_CAS_RETRIES =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        anyhow::bail!("Mission Board update conflicted repeatedly; retry the operation")
    }

    pub(super) async fn list_crew(&self) -> anyhow::Result<Value> {
        let chat_id = self.zeron.origin().chat_id.as_deref();
        self.zeron
            .call(methods::LIST_CREW, json!({ "chatId": chat_id }))
            .await
    }

    async fn mission_plan(&self, args: MissionPlanArgs) -> anyhow::Result<Value> {
        let chat_id = self.require_origin_chat()?;
        // Validate any custom role slugs against the active fleet preset so typos
        // (e.g. `reveiwer`) fail fast instead of becoming writable custom roles.
        let non_builtin_roles: Vec<&str> = args
            .tasks
            .iter()
            .filter_map(|item| item.role.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .filter(|role| !MissionRole::is_builtin_slug(role))
            .collect();
        if !non_builtin_roles.is_empty() {
            let crew: DispatchCrew = serde_json::from_value(self.list_crew().await?)?;
            for role in non_builtin_roles {
                anyhow::ensure!(
                    crew.preset.is_known_role(role),
                    "Unknown role '{role}'. Use a built-in role (implementer, reviewer, scout, tester, integrator, custom) or a custom role declared in fleet '{}' (see list_crew).",
                    crew.preset.name
                );
            }
        }
        let Some((reply, ())) = self
            .mutate_mission_board(&chat_id, |existing| {
                let now = Utc::now();
                let existing = existing.unwrap_or_else(|| MissionBoard {
                    mission_id: format!("m-{}", &uuid::Uuid::new_v4().to_string()[..8]),
                    wave: 1,
                    goal: args.goal.clone(),
                    status: MissionStatus::Active,
                    pause_reason: None,
                    tasks: Vec::new(),
                    completion_summary: None,
                    updated_at: now,
                });
                let mut tasks = Vec::with_capacity(args.tasks.len());
                for item in &args.tasks {
                    let parsed_role = item
                        .role
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(MissionRole::parse_with_name);
                    if let Some(mut prev) =
                        existing.tasks.iter().find(|t| t.id == item.id).cloned()
                    {
                        prev.title = item.title.clone();
                        if let Some((role, role_name)) = parsed_role {
                            prev.role = role;
                            prev.role_name = role_name;
                        }
                        prev.depends_on = item.depends_on.clone();
                        if let Some(iso) = item.isolation {
                            prev.isolation = iso;
                        }
                        if let Some(max) = item.max_attempts {
                            prev.max_attempts = max;
                        }
                        prev.updated_at = now;
                        tasks.push(prev);
                    } else {
                        let (role, role_name) =
                            parsed_role.unwrap_or((MissionRole::Implementer, None));
                        tasks.push(MissionTask {
                            id: item.id.clone(),
                            title: item.title.clone(),
                            role,
                            role_name,
                            depends_on: item.depends_on.clone(),
                            isolation: item.isolation.unwrap_or(TaskIsolation::Auto),
                            max_attempts: item.max_attempts.unwrap_or(0),
                            updated_at: now,
                            ..Default::default()
                        });
                    }
                }
                let board = MissionBoard {
                    mission_id: existing.mission_id,
                    wave: args.wave.unwrap_or(existing.wave.max(1)),
                    goal: args.goal.clone(),
                    status: MissionStatus::Active,
                    pause_reason: None,
                    tasks,
                    completion_summary: None,
                    updated_at: now,
                };
                Ok(Some((board, ())))
            })
            .await?
        else {
            anyhow::bail!("failed to save Mission Board");
        };
        Ok(reply)
    }

    async fn mission_update(&self, args: MissionUpdateArgs) -> anyhow::Result<Value> {
        let chat_id = self.require_origin_chat()?;
        let Some((reply, ())) = self
            .mutate_mission_board(&chat_id, |existing| {
                let mut board = existing.ok_or_else(|| {
                    anyhow::anyhow!("No Mission Board yet; call mission_plan first")
                })?;
                let task = board.task_mut(&args.task_id).ok_or_else(|| {
                    anyhow::anyhow!("No task '{}' on the Mission Board", args.task_id)
                })?;
                let now = Utc::now();
                if let Some(status) = args.status {
                    task.status = status;
                }
                if let Some(cid) = &args.worker_chat_id {
                    task.worker_chat_id = Some(cid.clone());
                }
                if let Some(cid) = &args.reviewer_chat_id {
                    task.reviewer_chat_id = Some(cid.clone());
                }
                if let Some(branch) = &args.branch {
                    task.branch = Some(branch.clone());
                }
                if let Some(wt) = &args.worktree_path {
                    task.worktree_path = Some(wt.clone());
                }
                if let Some(sha) = &args.head_commit {
                    task.head_commit = Some(sha.clone());
                }
                if let Some(summary) = &args.summary {
                    task.summary = Some(summary.clone());
                }
                if let Some(err) = &args.last_error {
                    task.last_error = if err.trim().is_empty() {
                        None
                    } else {
                        Some(err.clone())
                    };
                }
                if let Some(rev) = &args.review {
                    task.reviewer_chat_id = Some(rev.reviewer_chat_id.clone());
                    task.review = Some(ReviewRecord {
                        reviewer_chat_id: rev.reviewer_chat_id.clone(),
                        harness: rev.harness,
                        commit_sha: rev.commit_sha.clone(),
                        verdict: rev.verdict,
                        summary: rev.summary.clone(),
                        reviewed_at: now,
                    });
                    if args.status.is_none() {
                        task.status = match rev.verdict {
                            ReviewVerdict::Approved => MissionTaskStatus::Reviewing,
                            ReviewVerdict::ChangesRequested => MissionTaskStatus::FixRequested,
                        };
                    }
                }
                task.updated_at = now;
                board.updated_at = now;
                Ok(Some((board, ())))
            })
            .await?
        else {
            anyhow::bail!("failed to update Mission Board");
        };
        Ok(reply)
    }

    async fn mission_land(&self, args: MissionLandArgs) -> anyhow::Result<Value> {
        let chat_id = self.require_origin_chat()?;
        self.zeron
            .call(
                methods::LAND_MISSION_TASK,
                json!({
                    "chatId": chat_id,
                    "taskId": args.task_id,
                    "commitMessage": args.commit_message,
                }),
            )
            .await
    }

    async fn mission_discard(&self, args: MissionDiscardArgs) -> anyhow::Result<Value> {
        let chat_id = self.require_origin_chat()?;
        self.zeron
            .call(
                methods::DISCARD_MISSION_TASK,
                json!({
                    "chatId": chat_id,
                    "taskId": args.task_id,
                    "reason": args.reason,
                }),
            )
            .await
    }

    async fn mission_complete(&self, args: MissionCompleteArgs) -> anyhow::Result<Value> {
        let chat_id = self.require_origin_chat()?;
        let Some((reply, ())) = self
            .mutate_mission_board(&chat_id, |existing| {
                let now = Utc::now();
                let mut board = existing.unwrap_or_else(|| MissionBoard {
                    mission_id: format!("m-{}", &uuid::Uuid::new_v4().to_string()[..8]),
                    wave: 1,
                    goal: "Mission".into(),
                    ..Default::default()
                });
                board.status = MissionStatus::Completed;
                board.pause_reason = None;
                board.completion_summary = Some(args.summary.clone());
                board.updated_at = now;
                Ok(Some((board, ())))
            })
            .await?
        else {
            anyhow::bail!("failed to complete Mission Board");
        };
        Ok(reply)
    }

    /// Auto-binds a newly spawned worker chat onto its Mission Board task using optimistic
    /// concurrency control without incrementing `attempts` yet so engine guardrails check the
    /// pre-increment count. Returns a conditional rollback record so callers can safely revert
    /// only their own binding.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn bind_worker_to_mission(
        &self,
        parent_chat_id: &str,
        task_id: &str,
        role: Option<(MissionRole, Option<String>)>,
        worker_chat_id: &str,
        target_device_id: &str,
        harness: HarnessId,
        model: Option<String>,
        isolation: TaskIsolation,
        worktree_id: Option<String>,
        worktree_path: Option<String>,
        branch: Option<String>,
        base_commit: Option<String>,
    ) -> anyhow::Result<Option<BoundWorkerRollback>> {
        let res = self
            .mutate_mission_board(parent_chat_id, |existing| {
                let Some(mut board) = existing else {
                    return Ok(None);
                };
                let Some(rollback) = apply_bind_worker_to_mission(
                    &mut board,
                    task_id,
                    role.clone(),
                    worker_chat_id,
                    target_device_id,
                    harness,
                    model.clone(),
                    isolation,
                    worktree_id.clone(),
                    worktree_path.clone(),
                    branch.clone(),
                    base_commit.clone(),
                    Utc::now(),
                ) else {
                    return Ok(None);
                };
                Ok(Some((board, rollback)))
            })
            .await?;
        Ok(res.map(|(_, rb)| rb))
    }

    /// Commits attempt count and running/reviewing status once delegation & delivery succeed,
    /// conditioned on `child_chat_id` still owning the task's binding.
    pub(super) async fn commit_worker_dispatch(
        &self,
        parent_chat_id: &str,
        task_id: &str,
        child_chat_id: &str,
        is_reviewer: bool,
    ) -> anyhow::Result<()> {
        let _ = self
            .mutate_mission_board(parent_chat_id, |existing| {
                let Some(mut board) = existing else {
                    return Ok(None);
                };
                if apply_commit_worker_dispatch(
                    &mut board,
                    task_id,
                    child_chat_id,
                    is_reviewer,
                    Utc::now(),
                ) {
                    Ok(Some((board, ())))
                } else {
                    Ok(None)
                }
            })
            .await?;
        Ok(())
    }

    /// Conditionally restores a task's binding fields ONLY if `rollback.child_chat_id` still
    /// owns that binding, preserving concurrent edits to other tasks, reviews, attempts, and
    /// any guardrail pause status recorded on the board.
    pub(super) async fn rollback_worker_binding(
        &self,
        parent_chat_id: &str,
        rollback: &BoundWorkerRollback,
    ) -> anyhow::Result<bool> {
        let res = self
            .mutate_mission_board(parent_chat_id, |existing| {
                let Some(mut board) = existing else {
                    return Ok(None);
                };
                if !apply_rollback_worker_binding(&mut board, rollback, Utc::now()) {
                    return Ok(None);
                }
                Ok(Some((board, ())))
            })
            .await?;
        Ok(res.is_some())
    }

    /// Tracks a new turn/queued attempt dispatched via `send_message` to an existing bound mission worker.
    pub(super) async fn note_worker_message_dispatched(
        &self,
        parent_chat_id: &str,
        child_chat_id: &str,
    ) -> anyhow::Result<()> {
        let _ = self
            .mutate_mission_board(parent_chat_id, |existing| {
                let Some(mut board) = existing else {
                    return Ok(None);
                };
                let now = Utc::now();
                let mut changed = false;
                for task in &mut board.tasks {
                    if task.reviewer_chat_id.as_deref() == Some(child_chat_id) {
                        task.status = MissionTaskStatus::Reviewing;
                        task.updated_at = now;
                        changed = true;
                        break;
                    }
                    if task.worker_chat_id.as_deref() == Some(child_chat_id) {
                        task.attempts = task.attempts.saturating_add(1);
                        task.status = MissionTaskStatus::Running;
                        task.worktree_hibernated = false;
                        task.updated_at = now;
                        changed = true;
                        break;
                    }
                }
                if changed {
                    board.updated_at = now;
                    Ok(Some((board, ())))
                } else {
                    Ok(None)
                }
            })
            .await?;
        Ok(())
    }
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DispatchCrew {
    pub(super) preset: cielon_proto::CrewPreset,
    harnesses: Vec<DispatchHarness>,
    pub(super) max_depth: u8,
    // ListCrew already resolves chat > preset > global, leaving Inherit live.
    #[serde(default)]
    worker_access: cielon_proto::WorkerAccessPolicy,
}

#[derive(Deserialize)]
struct DispatchHarness {
    harness: HarnessId,
    #[serde(default = "default_true")]
    installed: bool,
    #[serde(default = "default_true")]
    enabled: bool,
    connected: bool,
    headroom: String,
}

impl DispatchHarness {
    fn eligibility(&self) -> CrewHarnessEligibility {
        CrewHarnessEligibility {
            harness: self.harness,
            installed: self.installed,
            enabled: self.enabled,
            connected: self.connected,
        }
    }
}

impl DispatchCrew {
    pub(super) fn worker_ceiling(
        &self,
        role_name: &str,
        navigator_access: cielon_proto::AccessMode,
    ) -> cielon_proto::AccessMode {
        self.preset
            .role_spec(role_name)
            .and_then(|spec| spec.worker_access)
            .unwrap_or(self.worker_access)
            .resolve(navigator_access)
    }

    pub(super) fn allows_harness(&self, harness: HarnessId) -> bool {
        harness != HarnessId::Mock && self.preset.allows_harness(harness)
    }

    pub(super) fn select_destination_harness(
        &self,
        args: &mut super::CreateChatArgs,
        implementer_harness: Option<HarnessId>,
        harnesses: &[crate::cielon::HarnessInfo],
        is_remote_non_cloud: bool,
        cloud: bool,
        target_label: &str,
    ) -> anyhow::Result<HarnessId> {
        let (role, role_name) = args
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(MissionRole::parse_with_name)
            .unwrap_or((MissionRole::Implementer, None));
        let effective_role = role_name.as_deref().unwrap_or(role.as_str());
        let preferred = self
            .preset
            .role_spec(effective_role)
            .map(|r| r.preferred.as_slice())
            .unwrap_or_default();
        let is_eligible = |h: &&crate::cielon::HarnessInfo| -> bool {
            if !self.allows_harness(h.id) {
                return false;
            }
            if cloud && !super::CLOUD_HARNESSES.contains(&h.id) {
                return false;
            }
            let remote_unverified_account =
                is_remote_non_cloud && h.id.uses_agent_accounts() && h.signed_in != Some(true);
            h.connected() && !remote_unverified_account
        };
        let eligible: Vec<&crate::cielon::HarnessInfo> =
            harnesses.iter().filter(is_eligible).collect();
        let eligibilities: Vec<CrewHarnessEligibility> = eligible
            .iter()
            .map(|h| CrewHarnessEligibility {
                harness: h.id,
                installed: h.installed,
                enabled: h.enabled.unwrap_or(true),
                connected: true,
            })
            .collect();
        let enforce_cross_harness = role == MissionRole::Reviewer
            && self
                .preset
                .should_enforce_cross_harness_review(implementer_harness, &eligibilities);
        let chosen = eligible
            .into_iter()
            .min_by_key(|h| {
                let avoid_same =
                    enforce_cross_harness && implementer_harness.is_some_and(|ih| ih == h.id);
                let rank = preferred.iter().position(|t| t.harness == h.id);
                (
                    avoid_same,
                    rank.is_none(),
                    rank.unwrap_or(usize::MAX),
                    h.id != HarnessId::ClaudeCode,
                )
            })
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "No connected harness allowed by {} on {target_label}. Connect a provider on {target_label} or edit the fleet in Navigator settings.",
                    self.preset.name
                )
            })?
            .id;
        args.harness = Some(chosen.as_str().to_owned());
        if let Some(t) = preferred.iter().find(|t| t.harness == chosen) {
            if args.model.is_none() {
                args.model.clone_from(&t.model);
            }
            if args.reasoning.is_none() {
                args.reasoning = t
                    .reasoning
                    .map(|level| format!("{level:?}").to_ascii_lowercase());
            }
        }
        Ok(chosen)
    }

    #[cfg(test)]
    pub(super) fn configure(
        &self,
        args: &mut super::CreateChatArgs,
        implementer_harness: Option<HarnessId>,
        local_device: Option<&str>,
    ) -> anyhow::Result<()> {
        self.configure_with_resolved_device(args, implementer_harness, local_device, None)
    }

    pub(super) fn configure_with_resolved_device(
        &self,
        args: &mut super::CreateChatArgs,
        implementer_harness: Option<HarnessId>,
        local_device: Option<&str>,
        resolved_device: Option<&str>,
    ) -> anyhow::Result<()> {
        use cielon_proto::ExecutionTarget;
        let (role, role_name) = args
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(MissionRole::parse_with_name)
            .unwrap_or((MissionRole::Implementer, None));
        let effective_role = role_name.as_deref().unwrap_or(role.as_str());
        anyhow::ensure!(
            self.preset.is_known_role(effective_role),
            "Unknown role '{effective_role}'. Use a built-in role (implementer, reviewer, scout, tester, integrator, custom) or a custom role declared in fleet '{}' (see list_crew).",
            self.preset.name
        );
        let spec = self.preset.role_spec(effective_role);
        anyhow::ensure!(
            spec.is_none_or(|r| r.enabled),
            "Role {effective_role} is disabled in {}. Choose an enabled role from list_crew.",
            self.preset.name
        );
        let has_explicit_cwd = args
            .cwd
            .as_deref()
            .map(str::trim)
            .is_some_and(|c| !c.is_empty());
        let reusing_checkout = args.reuse_worktree_of.is_some() || has_explicit_cwd;
        if args.isolation.is_none()
            && let Some(spec) = spec
            && spec.default_isolation != TaskIsolation::Auto
            && !(spec.default_isolation == TaskIsolation::Worktree
                && (role.is_read_only() || reusing_checkout))
            && !(spec.default_isolation == TaskIsolation::Cloud && args.cloud == Some(false))
        {
            args.isolation = Some(spec.default_isolation);
        }
        // Reconcile TaskIsolation::Cloud BEFORE harness selection so cloud harnesses are chosen
        // and cloud-labeled tasks never silently execute on the shared local checkout.
        if args.isolation == Some(TaskIsolation::Cloud) {
            anyhow::ensure!(
                args.cloud != Some(false),
                "isolation 'cloud' cannot be used with cloud=false."
            );
            anyhow::ensure!(
                args.device
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none(),
                "isolation 'cloud' cannot be combined with an explicit device target."
            );
            args.cloud = Some(true);
        }
        let preferred = spec.map(|r| r.preferred.as_slice()).unwrap_or_default();
        let eligibilities: Vec<CrewHarnessEligibility> =
            self.harnesses.iter().map(DispatchHarness::eligibility).collect();
        let enforce_cross_harness = role == MissionRole::Reviewer
            && self
                .preset
                .should_enforce_cross_harness_review(implementer_harness, &eligibilities);
        let local_id = local_device.map(str::trim).filter(|s| !s.is_empty());
        let pre_resolved_device = resolved_device.map(str::trim).filter(|s| !s.is_empty());
        let target_is_local = |cloud_flag: Option<bool>, explicit_device: Option<&str>| -> bool {
            if cloud_flag == Some(true) {
                return false;
            }
            let effective_device = pre_resolved_device
                .or_else(|| explicit_device.map(str::trim).filter(|s| !s.is_empty()));
            effective_device.is_none() || effective_device == local_id
        };
        let target_is_remote_or_cloud = |target: &ExecutionTarget| -> bool {
            match target {
                ExecutionTarget::Cloud => true,
                ExecutionTarget::Device { device_id } => {
                    let dev = device_id.trim();
                    !dev.is_empty() && Some(dev) != local_id
                }
                ExecutionTarget::SameHost => false,
            }
        };

        let (selected_id, target_resolved) = if let Some(raw) = &args.harness {
            let id = super::parse_enum("harness", raw).map_err(anyhow::Error::msg)?;
            anyhow::ensure!(
                self.preset.allows_harness(id),
                "Harness {raw} is disallowed by {}. Choose an allowed harness from list_crew.",
                self.preset.name
            );
            anyhow::ensure!(
                id != HarnessId::Mock,
                "Harness {raw} is not eligible for fleet {}. Choose a connected harness from list_crew.",
                self.preset.name
            );
            let target = preferred.iter().find(|t| t.harness == id);
            if args.device.is_none() && args.cloud.is_none() {
                match target
                    .map(|t| &t.target)
                    .unwrap_or(&self.preset.default_target)
                {
                    ExecutionTarget::Cloud => {
                        args.cloud = Some(true);
                        if args.isolation.is_none() {
                            args.isolation = Some(TaskIsolation::Cloud);
                        }
                    }
                    ExecutionTarget::Device { device_id } if pre_resolved_device.is_none() => {
                        args.device = Some(device_id.clone());
                    }
                    ExecutionTarget::Device { .. } | ExecutionTarget::SameHost => {}
                }
            }
            // Only validate explicit harness connectivity against the local `crew.harnesses`
            // snapshot when the resolved execution target is the originating/local host.
            // Remote device (including project-resolved remote targets) and Cloud dispatches
            // rely on the destination host's check.
            if target_is_local(args.cloud, args.device.as_deref()) {
                let status = self
                    .harnesses
                    .iter()
                    .find(|h| h.harness == id)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "Harness {raw} is unavailable on this host. Choose a connected harness from list_crew."
                        )
                    })?;
                anyhow::ensure!(
                    status.installed,
                    "Harness {raw} is not installed on this host. Choose an installed, connected harness from list_crew."
                );
                anyhow::ensure!(
                    status.enabled,
                    "Harness {raw} is disabled in settings. Choose an enabled, connected harness from list_crew."
                );
                anyhow::ensure!(
                    status.connected,
                    "Harness {raw} is not connected (signed out). Sign in or choose a connected harness from list_crew."
                );
                anyhow::ensure!(
                    self.preset.is_eligible_crew_harness(status.eligibility()),
                    "Harness {raw} is not eligible for fleet {}. Choose a connected harness from list_crew.",
                    self.preset.name
                );
            }
            (Some(id), true)
        } else if !target_is_local(args.cloud, args.device.as_deref()) {
            // Remote device (explicit or resolved via `project`) or Cloud target:
            // skip originating-host connectivity checks and select from preset-allowed
            // preferred harnesses (or defer to destination host's connected harnesses).
            let resolved_cloud = args.cloud == Some(true);
            let picked = preferred
                .iter()
                .filter(|t| {
                    t.harness != HarnessId::Mock
                        && self.preset.allows_harness(t.harness)
                        && (!resolved_cloud || super::CLOUD_HARNESSES.contains(&t.harness))
                })
                .min_by_key(|t| {
                    let avoid_same = role == MissionRole::Reviewer
                        && self.preset.cross_harness_review
                        && implementer_harness.is_some_and(|ih| ih == t.harness);
                    let rank = preferred
                        .iter()
                        .position(|p| p.harness == t.harness)
                        .unwrap_or(usize::MAX);
                    (avoid_same, rank)
                })
                .map(|t| t.harness);
            (picked, true)
        } else {
            let local_pick = self
                .harnesses
                .iter()
                .filter(|h| self.preset.is_eligible_crew_harness(h.eligibility()))
                .filter(|h| args.cloud != Some(true) || super::CLOUD_HARNESSES.contains(&h.harness))
                .min_by_key(|h| {
                    let avoid_same_harness = enforce_cross_harness
                        && implementer_harness.is_some_and(|ih| ih == h.harness);
                    let rank = preferred.iter().position(|t| t.harness == h.harness);
                    let headroom = match h.headroom.as_str() {
                        "healthy" => 0,
                        "low" => 2,
                        "exhausted" => 3,
                        _ => 1,
                    };
                    (
                        avoid_same_harness,
                        rank.is_none(),
                        headroom == 3,
                        rank.unwrap_or(usize::MAX),
                        headroom,
                    )
                })
                .map(|h| h.harness);
            if let Some(id) = local_pick {
                (Some(id), false)
            } else {
                let remote_preferred = preferred
                    .iter()
                    .filter(|t| {
                        t.harness != HarnessId::Mock && self.preset.allows_harness(t.harness)
                    })
                    .filter(|t| {
                        let eff_target = match &t.target {
                            ExecutionTarget::SameHost => &self.preset.default_target,
                            other => other,
                        };
                        if !target_is_remote_or_cloud(eff_target) {
                            return false;
                        }
                        if matches!(eff_target, ExecutionTarget::Cloud)
                            && (args.cloud == Some(false)
                                || !super::CLOUD_HARNESSES.contains(&t.harness))
                        {
                            return false;
                        }
                        true
                    })
                    .min_by_key(|t| {
                        let avoid_same = role == MissionRole::Reviewer
                            && self.preset.cross_harness_review
                            && implementer_harness.is_some_and(|ih| ih == t.harness);
                        let rank = preferred
                            .iter()
                            .position(|p| p.harness == t.harness)
                            .unwrap_or(usize::MAX);
                        (avoid_same, rank)
                    })
                    .map(|t| t.harness);
                if let Some(id) = remote_preferred {
                    (Some(id), false)
                } else if target_is_remote_or_cloud(&self.preset.default_target)
                    && !(matches!(self.preset.default_target, ExecutionTarget::Cloud)
                        && args.cloud == Some(false))
                {
                    (None, false)
                } else {
                    anyhow::bail!(
                        "No connected harness allowed by {}. Connect a provider or edit the fleet in Navigator settings.",
                        self.preset.name
                    );
                }
            }
        };
        if let Some(id) = selected_id {
            args.harness = Some(id.as_str().to_owned());
        }
        let target = selected_id.and_then(|id| preferred.iter().find(|t| t.harness == id));
        if let Some(t) = target {
            if args.model.is_none() {
                args.model.clone_from(&t.model);
            }
            if args.reasoning.is_none() {
                args.reasoning = t
                    .reasoning
                    .map(|level| format!("{level:?}").to_ascii_lowercase());
            }
        }
        if !target_resolved && args.device.is_none() && args.cloud.is_none() {
            match target
                .map(|t| &t.target)
                .unwrap_or(&self.preset.default_target)
            {
                ExecutionTarget::Cloud => {
                    args.cloud = Some(true);
                    if args.isolation.is_none() {
                        args.isolation = Some(TaskIsolation::Cloud);
                    }
                }
                ExecutionTarget::Device { device_id } if pre_resolved_device.is_none() => {
                    args.device = Some(device_id.clone());
                }
                ExecutionTarget::Device { .. } | ExecutionTarget::SameHost => {}
            }
        }
        if args.isolation == Some(TaskIsolation::Remote) {
            anyhow::ensure!(
                args.cloud != Some(true),
                "isolation 'remote' cannot be combined with cloud=true."
            );
            let final_device = pre_resolved_device.or_else(|| {
                args.device
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
            anyhow::ensure!(
                final_device.is_some(),
                "isolation 'remote' requires a target remote device (pass `device` or configure an ExecutionTarget::Device in the active fleet preset)."
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;

    #[test]
    fn role_routing_respects_policy_headroom_and_overrides() {
        let mut crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"auto-crew","name":"Auto","denyHarnesses":["cursor"],
            "roles":[{"role":"implementer","defaultIsolation":"worktree","preferred":[
                {"harness":"cursor"},{"harness":"claude-code"},
                {"harness":"codex","model":"example","reasoning":"xhigh","target":{"kind":"cloud"}}
            ]},{"role":"tester","enabled":false}]},
            "maxDepth":2,"workerAccess":"supervised","harnesses":[
                {"harness":"cursor","connected":true,"headroom":"healthy"},
                {"harness":"claude-code","connected":true,"headroom":"exhausted"},
                {"harness":"mock","connected":true,"headroom":"healthy"},
                {"harness":"codex","connected":true,"headroom":"low"}]
        }))
        .unwrap();
        let mut args = serde_json::from_value(json!({})).unwrap();
        crew.configure(&mut args, None, None).unwrap();
        assert_eq!(args.harness.as_deref(), Some("codex"));
        assert_eq!(args.model.as_deref(), Some("example"));
        assert_eq!(args.reasoning.as_deref(), Some("xhigh"));
        assert_eq!(args.isolation, Some(TaskIsolation::Worktree));
        assert_eq!(args.cloud, Some(true));
        let mut explicit =
            serde_json::from_value(json!({"harness":"codex","model":"custom","cloud":false}))
                .unwrap();
        crew.configure(&mut explicit, None, None).unwrap();
        assert_eq!(explicit.cloud, Some(false));
        assert_eq!(explicit.model.as_deref(), Some("custom"));
        assert_eq!(explicit.reasoning.as_deref(), Some("xhigh"));
        for raw in [json!({"role":"tester"}), json!({"harness":"cursor"})] {
            assert!(
                crew.configure(&mut serde_json::from_value(raw).unwrap(), None, None)
                    .is_err()
            );
        }
        crew.preset.roles.clear();
        let mut fallback = serde_json::from_value(json!({})).unwrap();
        crew.configure(&mut fallback, None, None).unwrap();
        assert_eq!(fallback.harness.as_deref(), Some("codex"));
    }

    #[test]
    fn custom_role_routes_preferred_isolation_access_and_disabled_gate() {
        let crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"design","name":"Design","roles":[
                {"role":"ui-and-visual-specialist","workerAccess":"full-access","defaultIsolation":"worktree",
                 "preferred":[{"harness":"claude-code","model":"opus","reasoning":"high"}]},
                {"role":"blocked-specialist","enabled":false}
            ]},
            "maxDepth":2,"workerAccess":"supervised","harnesses":[
                {"harness":"codex","connected":true,"headroom":"healthy"},
                {"harness":"claude-code","connected":true,"headroom":"healthy"}]
        }))
        .unwrap();
        let mut args = serde_json::from_value(json!({"role":"ui-and-visual-specialist"})).unwrap();
        crew.configure(&mut args, None, None).unwrap();
        assert_eq!(args.harness.as_deref(), Some("claude-code"));
        assert_eq!(args.model.as_deref(), Some("opus"));
        assert_eq!(args.reasoning.as_deref(), Some("high"));
        assert_eq!(args.isolation, Some(TaskIsolation::Worktree));
        assert_eq!(
            crew.worker_ceiling("ui-and-visual-specialist", cielon_proto::AccessMode::Supervised),
            cielon_proto::AccessMode::FullAccess
        );
        let mut disabled = serde_json::from_value(json!({"role":"blocked-specialist"})).unwrap();
        assert!(crew.configure(&mut disabled, None, None).is_err());
    }

    #[test]
    fn reviewer_routing_honors_cross_harness_review_flag() {
        let make_crew = |cross_harness: bool| -> DispatchCrew {
            serde_json::from_value(json!({
                "preset":{"id":"review","name":"Review","crossHarnessReview":cross_harness,"roles":[
                    {"role":"reviewer","preferred":[{"harness":"codex"},{"harness":"claude-code"}]}
                ]},
                "maxDepth":1,"workerAccess":"inherit","harnesses":[
                    {"harness":"codex","connected":true,"headroom":"healthy"},
                    {"harness":"claude-code","connected":true,"headroom":"healthy"}]
            }))
            .unwrap()
        };

        let mut args_cross = serde_json::from_value(json!({"role":"reviewer"})).unwrap();
        make_crew(true)
            .configure(&mut args_cross, Some(HarnessId::Codex), None)
            .unwrap();
        assert_eq!(args_cross.harness.as_deref(), Some("claude-code"));

        let mut args_same = serde_json::from_value(json!({"role":"reviewer"})).unwrap();
        make_crew(false)
            .configure(&mut args_same, Some(HarnessId::Codex), None)
            .unwrap();
        assert_eq!(args_same.harness.as_deref(), Some("codex"));
    }

    #[test]
    fn reviewer_routing_ignores_mock_disabled_uninstalled_and_disconnected_harnesses() {
        let crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"cross-review","name":"Cross Review","crossHarnessReview":true,"roles":[
                {"role":"reviewer","preferred":[{"harness":"claude-code"},{"harness":"codex"}]}
            ]},
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","installed":true,"enabled":true,"connected":true,"headroom":"healthy"},
                {"harness":"mock","installed":true,"enabled":true,"connected":true,"headroom":"healthy"},
                {"harness":"claude-code","installed":true,"enabled":false,"connected":true,"headroom":"healthy"},
                {"harness":"cursor","installed":true,"enabled":true,"connected":false,"headroom":"healthy"},
                {"harness":"grok","installed":false,"enabled":true,"connected":true,"headroom":"healthy"}
            ]
        }))
        .unwrap();

        let mut args = serde_json::from_value(json!({"role":"reviewer"})).unwrap();
        crew.configure(&mut args, Some(HarnessId::Codex), None).unwrap();
        assert_eq!(args.harness.as_deref(), Some("codex"));
    }

    #[test]
    fn unknown_or_misspelled_role_slug_is_rejected() {
        let crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"auto-crew","name":"Auto","roles":[
                {"role":"implementer"},
                {"role":"reviewer"},
                {"role":"ui-specialist"}
            ]},
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","connected":true,"headroom":"healthy"}
            ]
        }))
        .unwrap();

        let mut typo = serde_json::from_value(json!({"role":"reveiwer"})).unwrap();
        let err = crew.configure(&mut typo, None, None).unwrap_err();
        assert!(err.to_string().contains("Unknown role 'reveiwer'"), "{err}");

        let mut declared = serde_json::from_value(json!({"role":"ui-specialist"})).unwrap();
        crew.configure(&mut declared, None, None).unwrap();
        assert_eq!(declared.harness.as_deref(), Some("codex"));
    }

    #[test]
    fn cloud_and_remote_isolation_reconcile_with_execution_target() {
        let crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"mixed","name":"Mixed","roles":[
                {"role":"implementer","defaultIsolation":"cloud","preferred":[{"harness":"codex"}]},
                {"role":"tester","defaultIsolation":"remote","preferred":[{"harness":"codex"}]}
            ]},
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","connected":true,"headroom":"healthy"}
            ]
        }))
        .unwrap();

        // Role with default_isolation=cloud automatically enables cloud=true.
        let mut cloud_role = serde_json::from_value(json!({"role":"implementer"})).unwrap();
        crew.configure(&mut cloud_role, None, None).unwrap();
        assert_eq!(cloud_role.isolation, Some(TaskIsolation::Cloud));
        assert_eq!(cloud_role.cloud, Some(true));

        // Explicit cloud=false overrides role default_isolation=cloud without leaving cloud label.
        let mut forced_local =
            serde_json::from_value(json!({"role":"implementer","cloud":false})).unwrap();
        crew.configure(&mut forced_local, None, None).unwrap();
        assert_eq!(forced_local.cloud, Some(false));
        assert_ne!(forced_local.isolation, Some(TaskIsolation::Cloud));

        // Explicit isolation=cloud with cloud=false is rejected.
        let mut conflict =
            serde_json::from_value(json!({"isolation":"cloud","cloud":false})).unwrap();
        assert!(crew.configure(&mut conflict, None, None).is_err());

        // Task with isolation=remote and no device target fails fast instead of running locally.
        let mut remote_missing = serde_json::from_value(json!({"role":"tester"})).unwrap();
        let err = crew.configure(&mut remote_missing, None, None).unwrap_err();
        assert!(err.to_string().contains("remote"), "{err}");

        // Task with isolation=remote and an explicit device target succeeds.
        let mut remote_ok =
            serde_json::from_value(json!({"role":"tester","device":"linux-box"})).unwrap();
        crew.configure(&mut remote_ok, None, None).unwrap();
        assert_eq!(remote_ok.isolation, Some(TaskIsolation::Remote));
        assert_eq!(remote_ok.device.as_deref(), Some("linux-box"));
    }

    #[test]
    fn rollback_and_commit_check_conditional_ownership_and_preserve_concurrent_work() {
        let now = Utc::now();
        let initial_t1 = MissionTask {
            id: "t1".into(),
            title: "Task 1".into(),
            status: MissionTaskStatus::Planned,
            ..Default::default()
        };
        let mut board = MissionBoard {
            mission_id: "m1".into(),
            status: MissionStatus::PausedGuardrail,
            pause_reason: Some(cielon_proto::MissionPauseReason::ConcurrencyCap { limit: 2 }),
            tasks: vec![
                MissionTask {
                    id: "t1".into(),
                    title: "Task 1".into(),
                    status: MissionTaskStatus::Running,
                    worker_chat_id: Some("worker-b".into()),
                    reviewer_chat_id: Some("reviewer-b".into()),
                    branch: Some("cielon/worker-b".into()),
                    attempts: 1,
                    ..Default::default()
                },
                MissionTask {
                    id: "t2".into(),
                    title: "Task 2".into(),
                    status: MissionTaskStatus::Running,
                    worker_chat_id: Some("worker-2".into()),
                    attempts: 1,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // Stale rollback for worker-a MUST NOT clobber worker-b's active binding or attempts.
        let stale_worker_rollback = BoundWorkerRollback {
            task_id: "t1".into(),
            child_chat_id: "worker-a".into(),
            is_reviewer: false,
            previous: initial_t1.clone(),
        };
        assert!(!apply_rollback_worker_binding(
            &mut board,
            &stale_worker_rollback,
            now
        ));
        assert_eq!(
            board.task("t1").unwrap().worker_chat_id.as_deref(),
            Some("worker-b")
        );
        assert_eq!(board.task("t1").unwrap().attempts, 1);
        assert_eq!(
            board.task("t2").unwrap().worker_chat_id.as_deref(),
            Some("worker-2")
        );

        // Stale commit for worker-a MUST NOT bump worker-b's attempts.
        assert!(!apply_commit_worker_dispatch(
            &mut board, "t1", "worker-a", false, now
        ));
        assert_eq!(board.task("t1").unwrap().attempts, 1);

        // Stale reviewer rollback for reviewer-a MUST NOT overwrite reviewer-b.
        let stale_rev_rollback = BoundWorkerRollback {
            task_id: "t1".into(),
            child_chat_id: "reviewer-a".into(),
            is_reviewer: true,
            previous: initial_t1.clone(),
        };
        assert!(!apply_rollback_worker_binding(
            &mut board,
            &stale_rev_rollback,
            now
        ));
        assert_eq!(
            board.task("t1").unwrap().reviewer_chat_id.as_deref(),
            Some("reviewer-b")
        );

        // Owned rollback for worker-b restores only worker-binding fields, preserving
        // concurrent reviewer binding, board guardrail pause status, and other tasks.
        let owned_worker_rollback = BoundWorkerRollback {
            task_id: "t1".into(),
            child_chat_id: "worker-b".into(),
            is_reviewer: false,
            previous: initial_t1,
        };
        assert!(apply_rollback_worker_binding(
            &mut board,
            &owned_worker_rollback,
            now
        ));
        assert_eq!(board.task("t1").unwrap().worker_chat_id, None);
        assert_eq!(
            board.task("t1").unwrap().reviewer_chat_id.as_deref(),
            Some("reviewer-b")
        );
        assert_eq!(board.status, MissionStatus::PausedGuardrail);
        assert_eq!(
            board.task("t2").unwrap().worker_chat_id.as_deref(),
            Some("worker-2")
        );
    }

    #[test]
    fn resolve_delivery_mode_distinguishes_steer_run_and_queue() {
        let working = cielon_proto::Session {
            last_turn_outcome: None,
            terminal_activity: None,
            last_completed_turn: None,
            chat_id: "c1".into(),
            device_id: "d1".into(),
            status: cielon_proto::SessionStatus::Working,
            started_at: None,
            updated_at: Utc::now(),
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting: None,
            blocked_on_wait: false,
        };
        let idle = cielon_proto::Session {
            status: cielon_proto::SessionStatus::Idle,
            ..working.clone()
        };
        let awaiting = cielon_proto::Session {
            status: cielon_proto::SessionStatus::AwaitingInput,
            ..working.clone()
        };
        assert_eq!(
            super::super::resolve_delivery_mode("auto", Some(&working), "c1").unwrap(),
            "steer"
        );
        assert_eq!(
            super::super::resolve_delivery_mode("auto", Some(&idle), "c1").unwrap(),
            "run"
        );
        assert_eq!(
            super::super::resolve_delivery_mode("steer", Some(&working), "c1").unwrap(),
            "steer"
        );
        // Explicit steer on an idle/absent session starts a new turn ("run") rather than a retry-exempt steer.
        assert_eq!(
            super::super::resolve_delivery_mode("steer", Some(&idle), "c1").unwrap(),
            "run"
        );
        assert_eq!(
            super::super::resolve_delivery_mode("steer", None, "c1").unwrap(),
            "run"
        );
        // Explicit steer while awaiting input queues for turn end rather than a retry-exempt steer.
        assert_eq!(
            super::super::resolve_delivery_mode("steer", Some(&awaiting), "c1").unwrap(),
            "queue"
        );
        assert_eq!(
            super::super::resolve_delivery_mode("queue", Some(&working), "c1").unwrap(),
            "queue"
        );
        assert_eq!(
            super::super::resolve_delivery_mode("queue", Some(&awaiting), "c1").unwrap(),
            "queue"
        );
        assert!(super::super::resolve_delivery_mode("auto", Some(&awaiting), "c1").is_err());
    }

    #[test]
    fn read_only_roles_honor_cloud_and_remote_isolation_and_reuse_skips_worktree() {
        let crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"ro-iso","name":"RO Isolation","roles":[
                {"role":"scout","defaultIsolation":"cloud","preferred":[{"harness":"codex"}]},
                {"role":"reviewer","defaultIsolation":"remote","preferred":[{"harness":"codex"}]},
                {"role":"integrator","defaultIsolation":"worktree","preferred":[{"harness":"codex"}]}
            ]},
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","connected":true,"headroom":"healthy"}
            ]
        }))
        .unwrap();

        // Read-only scout honors defaultIsolation=cloud.
        let mut scout_args = serde_json::from_value(json!({"role":"scout"})).unwrap();
        crew.configure(&mut scout_args, None, None).unwrap();
        assert_eq!(scout_args.isolation, Some(TaskIsolation::Cloud));
        assert_eq!(scout_args.cloud, Some(true));

        // Read-only reviewer honors defaultIsolation=remote when a device is provided.
        let mut rev_args =
            serde_json::from_value(json!({"role":"reviewer","device":"linux-box"})).unwrap();
        crew.configure(&mut rev_args, None, None).unwrap();
        assert_eq!(rev_args.isolation, Some(TaskIsolation::Remote));
        assert_eq!(rev_args.device.as_deref(), Some("linux-box"));

        // Writable integrator with defaultIsolation=worktree skips Worktree when reusing a checkout.
        let mut reuse_args =
            serde_json::from_value(json!({"role":"integrator","reuse_worktree_of":"t1"})).unwrap();
        crew.configure(&mut reuse_args, None, None).unwrap();
        assert_eq!(reuse_args.isolation, None);

        let mut explicit_cwd_args =
            serde_json::from_value(json!({"role":"integrator","cwd":"/tmp/existing-wt"})).unwrap();
        crew.configure(&mut explicit_cwd_args, None, None).unwrap();
        assert_eq!(explicit_cwd_args.isolation, None);

        // Read-only role with defaultIsolation=worktree skips Worktree.
        let ro_wt_crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"ro-wt","name":"RO WT","roles":[
                {"role":"reviewer","defaultIsolation":"worktree","preferred":[{"harness":"codex"}]}
            ]},
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","connected":true,"headroom":"healthy"}
            ]
        }))
        .unwrap();
        let mut ro_wt_args = serde_json::from_value(json!({"role":"reviewer"})).unwrap();
        ro_wt_crew.configure(&mut ro_wt_args, None, None).unwrap();
        assert_eq!(ro_wt_args.isolation, None);
    }

    #[test]
    fn reuse_worktree_fails_fast_for_missing_hibernated_pathless_or_navigator_cwd() {
        let base_raw = std::env::temp_dir().join(format!(
            "cielon-mcp-reuse-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&base_raw).unwrap();
        let base = base_raw.canonicalize().unwrap();
        let nav_repo = base.join("repo");
        let nav_sub = nav_repo.join("src");
        let sibling_wt = base.join("wt-1");
        let nested_wt = nav_repo.join(".worktrees/wt-nested");
        let missing_wt = base.join("does-not-exist");
        std::fs::create_dir_all(&nav_sub).unwrap();

        let run_git = |dir: &std::path::Path, args: &[&str]| {
            let out = std::process::Command::new("git")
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
        run_git(&nav_repo, &["init", "-b", "main"]);
        std::fs::write(nav_sub.join("lib.rs"), "pub fn x() {}\n").unwrap();
        run_git(&nav_repo, &["add", "."]);
        run_git(&nav_repo, &["commit", "-m", "init"]);
        run_git(
            &nav_repo,
            &["worktree", "add", "-b", "wt-sib", sibling_wt.to_str().unwrap()],
        );
        run_git(
            &nav_repo,
            &["worktree", "add", "-b", "wt-nested", nested_wt.to_str().unwrap()],
        );

        let nav_str = nav_repo.to_str().unwrap();
        let nav_sub_str = nav_sub.to_str().unwrap();
        let sib_str = sibling_wt.to_str().unwrap();
        let nested_str = nested_wt.to_str().unwrap();
        let missing_str = missing_wt.to_str().unwrap();

        let board = MissionBoard {
            mission_id: "m-reuse".into(),
            tasks: vec![
                MissionTask {
                    id: "ok".into(),
                    worktree_id: Some("wt-1".into()),
                    worktree_path: Some(sib_str.into()),
                    branch: Some("cielon/ok".into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "nested".into(),
                    worktree_id: Some("wt-nested".into()),
                    worktree_path: Some(nested_str.into()),
                    branch: Some("cielon/nested".into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "same-as-nav".into(),
                    worktree_id: Some("wt-stale".into()),
                    worktree_path: Some(nav_str.into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "same-as-nav-sub".into(),
                    worktree_id: Some("wt-sub".into()),
                    worktree_path: Some(nav_sub_str.into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "nonexistent".into(),
                    worktree_id: Some("wt-gone".into()),
                    worktree_path: Some(missing_str.into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "shared".into(),
                    worktree_path: None,
                    ..Default::default()
                },
                MissionTask {
                    id: "blank".into(),
                    worktree_path: Some("   ".into()),
                    ..Default::default()
                },
                MissionTask {
                    id: "sleeping".into(),
                    worktree_id: Some("wt-2".into()),
                    worktree_path: Some(sib_str.into()),
                    worktree_hibernated: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        assert!(resolve_reused_worktree(None, "ok", &[nav_str]).is_err());
        assert!(resolve_reused_worktree(Some(&board), "  ", &[nav_str]).is_err());
        assert!(resolve_reused_worktree(Some(&board), "missing", &[nav_str]).is_err());
        assert!(resolve_reused_worktree(Some(&board), "shared", &[nav_str]).is_err());
        assert!(resolve_reused_worktree(Some(&board), "blank", &[nav_str]).is_err());
        let hib_err = resolve_reused_worktree(Some(&board), "sleeping", &[nav_str])
            .unwrap_err()
            .to_string();
        assert!(hib_err.contains("hibernated"), "{hib_err}");

        // Non-existent worktree path fails fast.
        let missing_err = resolve_reused_worktree(Some(&board), "nonexistent", &[nav_str])
            .unwrap_err()
            .to_string();
        assert!(missing_err.contains("does not exist"), "{missing_err}");

        // Worktree pointing to Navigator's own checkout (or subdir) fails fast upfront!
        let same_err = resolve_reused_worktree(Some(&board), "same-as-nav", &[nav_str])
            .unwrap_err()
            .to_string();
        assert!(same_err.contains("same checkout"), "{same_err}");
        let sub_err = resolve_reused_worktree(Some(&board), "same-as-nav-sub", &[nav_str])
            .unwrap_err()
            .to_string();
        assert!(sub_err.contains("same checkout"), "{sub_err}");

        // Fail-closed: empty, blank, or uncanonicalizable Navigator CWDs MUST refuse reuse!
        let empty_err = resolve_reused_worktree(Some(&board), "ok", &[])
            .unwrap_err()
            .to_string();
        assert!(empty_err.contains("missing"), "{empty_err}");
        let blank_err = resolve_reused_worktree(Some(&board), "ok", &[""])
            .unwrap_err()
            .to_string();
        assert!(blank_err.contains("blank"), "{blank_err}");
        let mixed_blank_err = resolve_reused_worktree(Some(&board), "ok", &[nav_str, "   "])
            .unwrap_err()
            .to_string();
        assert!(mixed_blank_err.contains("blank"), "{mixed_blank_err}");
        let bad_nav_err = resolve_reused_worktree(Some(&board), "ok", &[nav_str, missing_str])
            .unwrap_err()
            .to_string();
        assert!(bad_nav_err.contains("canonicalize"), "{bad_nav_err}");

        // Distinct sibling worktree AND nested Git worktree inside repo are accepted!
        let resolved = resolve_reused_worktree(Some(&board), "ok", &[nav_str]).unwrap();
        assert_eq!(
            resolved,
            ReusedWorktree {
                path: sib_str.into(),
                worktree_id: Some("wt-1".into()),
                branch: Some("cielon/ok".into()),
            }
        );
        let resolved_nested =
            resolve_reused_worktree(Some(&board), "nested", &[nav_str]).unwrap();
        assert_eq!(resolved_nested.path, nested_str);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bind_worker_to_mission_clears_stale_worktree_metadata_on_shared_rebind() {
        let now = Utc::now();
        let mut board = MissionBoard {
            mission_id: "m-bind".into(),
            tasks: vec![MissionTask {
                id: "t1".into(),
                title: "Task 1".into(),
                worker_chat_id: Some("worker-1".into()),
                isolation: TaskIsolation::Worktree,
                worktree_id: Some("wt-old".into()),
                worktree_path: Some("/tmp/wt-old".into()),
                branch: Some("cielon/old".into()),
                base_commit: Some("deadbeef".into()),
                worktree_hibernated: true,
                ..Default::default()
            }],
            ..Default::default()
        };

        // Rebind to a shared worker (no distinct worktree): stale worktree fields MUST be cleared.
        let rollback = apply_bind_worker_to_mission(
            &mut board,
            "t1",
            Some((MissionRole::Implementer, None)),
            "worker-2",
            "dev-1",
            HarnessId::Codex,
            Some("gpt-5".into()),
            TaskIsolation::Shared,
            None,
            None,
            Some("main".into()),
            Some("cafebabe".into()),
            now,
        )
        .expect("rebind succeeds");
        let task = board.task("t1").unwrap();
        assert_eq!(task.worker_chat_id.as_deref(), Some("worker-2"));
        assert_eq!(task.isolation, TaskIsolation::Shared);
        assert_eq!(task.worktree_id, None);
        assert_eq!(task.worktree_path, None);
        assert_eq!(task.branch, None);
        assert_eq!(task.base_commit, None);
        assert!(!task.worktree_hibernated);

        // Conditional rollback restores the previous worktree metadata cleanly.
        assert!(apply_rollback_worker_binding(&mut board, &rollback, now));
        let restored = board.task("t1").unwrap();
        assert_eq!(restored.worker_chat_id.as_deref(), Some("worker-1"));
        assert_eq!(restored.worktree_id.as_deref(), Some("wt-old"));
        assert_eq!(restored.worktree_path.as_deref(), Some("/tmp/wt-old"));
        assert_eq!(restored.branch.as_deref(), Some("cielon/old"));
        assert_eq!(restored.base_commit.as_deref(), Some("deadbeef"));
        assert!(restored.worktree_hibernated);
    }

    #[test]
    fn explicit_harness_dispatch_rejects_uninstalled_disabled_disconnected_and_missing() {
        let crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"auto-crew","name":"Auto","roles":[{"role":"implementer"}]},
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","installed":true,"enabled":true,"connected":true,"headroom":"healthy"},
                {"harness":"claude-code","installed":true,"enabled":true,"connected":false,"headroom":"unknown"},
                {"harness":"cursor","installed":false,"enabled":true,"connected":true,"headroom":"unknown"},
                {"harness":"grok","installed":true,"enabled":false,"connected":true,"headroom":"unknown"},
                {"harness":"mock","installed":true,"enabled":true,"connected":true,"headroom":"healthy"}
            ]
        }))
        .unwrap();

        let mut connected = serde_json::from_value(json!({"harness":"codex"})).unwrap();
        crew.configure(&mut connected, None, Some("dev-local")).unwrap();
        assert_eq!(connected.harness.as_deref(), Some("codex"));

        for (raw, needle) in [
            ("claude-code", "not connected"),
            ("cursor", "not installed"),
            ("grok", "disabled"),
            ("mock", "not eligible"),
            ("opencode", "unavailable"),
        ] {
            let mut args = serde_json::from_value(json!({"harness": raw})).unwrap();
            let err = crew
                .configure(&mut args, None, Some("dev-local"))
                .expect_err(&format!("explicit harness {raw} must be rejected"))
                .to_string();
            assert!(
                err.contains(needle),
                "expected '{needle}' in error for {raw}, got: {err}"
            );
        }

        // Explicitly targeting local_device still validates local connectivity.
        let mut explicit_local =
            serde_json::from_value(json!({"harness":"claude-code","device":"dev-local"})).unwrap();
        assert!(
            crew.configure(&mut explicit_local, None, Some("dev-local"))
                .unwrap_err()
                .to_string()
                .contains("not connected")
        );

        // Targeting a remote device or Cloud skips the originating-host connectivity check!
        let mut remote_args =
            serde_json::from_value(json!({"harness":"claude-code","device":"dev-remote"})).unwrap();
        crew.configure(&mut remote_args, None, Some("dev-local"))
            .unwrap();
        assert_eq!(remote_args.harness.as_deref(), Some("claude-code"));

        let mut cloud_args =
            serde_json::from_value(json!({"harness":"claude-code","cloud":true})).unwrap();
        crew.configure(&mut cloud_args, None, Some("dev-local"))
            .unwrap();
        assert_eq!(cloud_args.harness.as_deref(), Some("claude-code"));

        // Preset-routed remote ExecutionTarget::Device also skips originating-host check.
        let remote_preset_crew: DispatchCrew = serde_json::from_value(json!({
            "preset":{
                "id":"remote-crew","name":"Remote","denyHarnesses":["grok"],
                "roles":[{"role":"implementer","preferred":[
                    {"harness":"claude-code","target":{"kind":"device","deviceId":"dev-remote"}}
                ]}]
            },
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"claude-code","installed":true,"enabled":true,"connected":false,"headroom":"unknown"}
            ]
        }))
        .unwrap();
        let mut preset_remote = serde_json::from_value(json!({"harness":"claude-code"})).unwrap();
        remote_preset_crew
            .configure(&mut preset_remote, None, Some("dev-local"))
            .unwrap();
        assert_eq!(preset_remote.device.as_deref(), Some("dev-remote"));

        // Preset denyHarnesses policy is STILL enforced even for remote targets!
        let mut denied_remote =
            serde_json::from_value(json!({"harness":"grok","device":"dev-remote"})).unwrap();
        assert!(
            remote_preset_crew
                .configure(&mut denied_remote, None, Some("dev-local"))
                .unwrap_err()
                .to_string()
                .contains("disallowed")
        );
    }

    #[test]
    fn project_resolved_remote_device_skips_local_connectivity_for_explicit_and_auto_harness() {
        // Originating host has NO connected harnesses at all.
        let crew_with_pref: DispatchCrew = serde_json::from_value(json!({
            "preset":{
                "id":"remote-pref","name":"RemotePref","denyHarnesses":["grok"],
                "roles":[{"role":"implementer","preferred":[{"harness":"codex","model":"gpt-5"}]}]
            },
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","installed":true,"enabled":true,"connected":false,"headroom":"unknown"},
                {"harness":"claude-code","installed":true,"enabled":true,"connected":false,"headroom":"unknown"}
            ]
        }))
        .unwrap();

        // Explicit harness + project-resolved remote device (no args.device) skips local check.
        let mut explicit_project =
            serde_json::from_value(json!({"harness":"codex","project":"space-unique"})).unwrap();
        crew_with_pref
            .configure_with_resolved_device(
                &mut explicit_project,
                None,
                Some("dev-local"),
                Some("dev-remote"),
            )
            .unwrap();
        assert_eq!(explicit_project.harness.as_deref(), Some("codex"));

        // Automatic harness + project-resolved remote device selects preferred harness without local check.
        let mut auto_project =
            serde_json::from_value(json!({"project":"space-unique","isolation":"remote"})).unwrap();
        crew_with_pref
            .configure_with_resolved_device(
                &mut auto_project,
                None,
                Some("dev-local"),
                Some("dev-remote"),
            )
            .unwrap();
        assert_eq!(auto_project.harness.as_deref(), Some("codex"));
        assert_eq!(auto_project.model.as_deref(), Some("gpt-5"));

        // Automatic harness + empty preferred + project-resolved remote device leaves harness unset
        // for destination-host selection instead of failing on originating-host connectivity.
        let crew_no_pref: DispatchCrew = serde_json::from_value(json!({
            "preset":{"id":"auto-crew","name":"Auto","roles":[{"role":"implementer"}]},
            "maxDepth":1,"workerAccess":"inherit","harnesses":[
                {"harness":"codex","installed":true,"enabled":true,"connected":false,"headroom":"unknown"}
            ]
        }))
        .unwrap();
        let mut auto_no_pref = serde_json::from_value(json!({"project":"space-unique"})).unwrap();
        crew_no_pref
            .configure_with_resolved_device(
                &mut auto_no_pref,
                None,
                Some("dev-local"),
                Some("dev-remote"),
            )
            .unwrap();
        assert_eq!(auto_no_pref.harness, None);

        // Project resolving to LOCAL device STILL enforces local connectivity for both explicit & auto!
        let mut local_explicit =
            serde_json::from_value(json!({"harness":"codex","project":"space-1"})).unwrap();
        assert!(
            crew_with_pref
                .configure_with_resolved_device(
                    &mut local_explicit,
                    None,
                    Some("dev-local"),
                    Some("dev-local"),
                )
                .unwrap_err()
                .to_string()
                .contains("not connected")
        );
        let mut local_auto = serde_json::from_value(json!({"project":"space-1"})).unwrap();
        assert!(
            crew_with_pref
                .configure_with_resolved_device(
                    &mut local_auto,
                    None,
                    Some("dev-local"),
                    Some("dev-local"),
                )
                .unwrap_err()
                .to_string()
                .contains("No connected harness")
        );
    }

    #[test]
    fn navigator_catalog_keeps_list_crew_contract_with_fleet_descriptions() {
        let defs = catalog();
        let list_crew = defs
            .iter()
            .find(|d| d.name == LIST_CREW)
            .expect("list_crew tool present");
        assert_eq!(list_crew.name, "list_crew");
        assert!(list_crew.description.contains("Fleet Preset"));
        assert!(!list_crew.description.contains("Crew Preset"));

        let plan = defs
            .iter()
            .find(|d| d.name == MISSION_PLAN)
            .expect("mission_plan tool present");
        let role_desc = plan.input_schema["properties"]["tasks"]["items"]["properties"]["role"]
            ["description"]
            .as_str()
            .unwrap();
        assert!(role_desc.contains("Fleet Preset"));
        assert!(!role_desc.contains("Crew Preset"));
    }
}
