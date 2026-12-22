use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use zeron_proto::{
    HarnessId, MissionBoard, MissionRole, MissionStatus, MissionTask, MissionTaskStatus,
    ReviewRecord, ReviewVerdict, TaskIsolation,
};
use zeron_rpc::methods;

use super::{ToolDef, Tools, parse};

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
            description: "Inspect the active Navigator Crew Preset, role failover preferences, connected harnesses with live rate-limit headroom, Cloud availability, and active guardrail limits.",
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
                                "role": { "type": "string", "description": "Built-in role ('implementer', 'reviewer', 'scout', 'tester', 'integrator') or any custom role slug defined in the active Crew Preset (e.g. 'ui-and-visual-specialist')." },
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

    pub(super) async fn save_mission_board(
        &self,
        chat_id: &str,
        board: &MissionBoard,
    ) -> anyhow::Result<Value> {
        self.zeron
            .call(
                methods::UPSERT_MISSION_BOARD,
                json!({ "chatId": chat_id, "board": board }),
            )
            .await
    }

    pub(super) async fn list_crew(&self) -> anyhow::Result<Value> {
        let chat_id = self.zeron.origin().chat_id.as_deref();
        self.zeron
            .call(methods::LIST_CREW, json!({ "chatId": chat_id }))
            .await
    }

    async fn mission_plan(&self, args: MissionPlanArgs) -> anyhow::Result<Value> {
        let chat_id = self.require_origin_chat()?;
        let now = Utc::now();
        let existing = self
            .fetch_mission_board(&chat_id)
            .await?
            .unwrap_or_else(|| MissionBoard {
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
        for item in args.tasks {
            let parsed_role = item
                .role
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(MissionRole::parse_with_name);
            if let Some(mut prev) = existing.tasks.iter().find(|t| t.id == item.id).cloned() {
                prev.title = item.title;
                if let Some((role, role_name)) = parsed_role {
                    prev.role = role;
                    prev.role_name = role_name;
                }
                prev.depends_on = item.depends_on;
                if let Some(iso) = item.isolation {
                    prev.isolation = iso;
                }
                if let Some(max) = item.max_attempts {
                    prev.max_attempts = max;
                }
                prev.updated_at = now;
                tasks.push(prev);
            } else {
                let (role, role_name) = parsed_role.unwrap_or((MissionRole::Implementer, None));
                tasks.push(MissionTask {
                    id: item.id,
                    title: item.title,
                    role,
                    role_name,
                    depends_on: item.depends_on,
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
            goal: args.goal,
            status: MissionStatus::Active,
            pause_reason: None,
            tasks,
            completion_summary: None,
            updated_at: now,
        };
        self.save_mission_board(&chat_id, &board).await
    }

    async fn mission_update(&self, args: MissionUpdateArgs) -> anyhow::Result<Value> {
        let chat_id = self.require_origin_chat()?;
        let mut board = self
            .fetch_mission_board(&chat_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("No Mission Board yet; call mission_plan first"))?;
        let task = board
            .task_mut(&args.task_id)
            .ok_or_else(|| anyhow::anyhow!("No task '{}' on the Mission Board", args.task_id))?;
        let now = Utc::now();
        if let Some(status) = args.status {
            task.status = status;
        }
        if let Some(cid) = args.worker_chat_id {
            task.worker_chat_id = Some(cid);
        }
        if let Some(cid) = args.reviewer_chat_id {
            task.reviewer_chat_id = Some(cid);
        }
        if let Some(branch) = args.branch {
            task.branch = Some(branch);
        }
        if let Some(wt) = args.worktree_path {
            task.worktree_path = Some(wt);
        }
        if let Some(sha) = args.head_commit {
            task.head_commit = Some(sha);
        }
        if let Some(summary) = args.summary {
            task.summary = Some(summary);
        }
        if let Some(err) = args.last_error {
            task.last_error = if err.trim().is_empty() {
                None
            } else {
                Some(err)
            };
        }
        if let Some(rev) = args.review {
            task.reviewer_chat_id = Some(rev.reviewer_chat_id.clone());
            task.review = Some(ReviewRecord {
                reviewer_chat_id: rev.reviewer_chat_id,
                harness: rev.harness,
                commit_sha: rev.commit_sha,
                verdict: rev.verdict,
                summary: rev.summary,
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
        self.save_mission_board(&chat_id, &board).await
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
        let now = Utc::now();
        let mut board = self
            .fetch_mission_board(&chat_id)
            .await?
            .unwrap_or_else(|| MissionBoard {
                mission_id: format!("m-{}", &uuid::Uuid::new_v4().to_string()[..8]),
                wave: 1,
                goal: "Mission".into(),
                ..Default::default()
            });
        board.status = MissionStatus::Completed;
        board.pause_reason = None;
        board.completion_summary = Some(args.summary);
        board.updated_at = now;
        self.save_mission_board(&chat_id, &board).await
    }

    /// Auto-binds a newly spawned worker chat onto its Mission Board task (best-effort)
    /// without incrementing `attempts` yet so engine guardrails check the pre-increment count.
    /// Returns the prior `MissionTask` snapshot so callers can roll back on guardrail rejection.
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
    ) -> Option<MissionTask> {
        let Ok(Some(mut board)) = self.fetch_mission_board(parent_chat_id).await else {
            return None;
        };
        let task = board.task_mut(task_id)?;
        let previous = task.clone();
        let now = Utc::now();
        if role.as_ref().is_some_and(|(r, _)| *r == MissionRole::Reviewer) {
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
            if let Some(id) = worktree_id {
                task.worktree_id = Some(id);
            }
            if let Some(path) = worktree_path {
                task.worktree_path = Some(path);
            }
            if let Some(br) = branch {
                task.branch = Some(br);
            }
            if let Some(base) = base_commit {
                task.base_commit = Some(base);
            }
            task.worktree_hibernated = false;
        }
        task.updated_at = now;
        board.updated_at = now;
        let _ = self.save_mission_board(parent_chat_id, &board).await;
        Some(previous)
    }

    /// Commits attempt count and running/reviewing status once delegation & delivery succeed.
    pub(super) async fn commit_worker_dispatch(
        &self,
        parent_chat_id: &str,
        task_id: &str,
        is_reviewer: bool,
    ) {
        let Ok(Some(mut board)) = self.fetch_mission_board(parent_chat_id).await else {
            return;
        };
        let Some(task) = board.task_mut(task_id) else {
            return;
        };
        let now = Utc::now();
        if is_reviewer {
            task.status = MissionTaskStatus::Reviewing;
        } else {
            task.attempts = task.attempts.saturating_add(1);
            task.status = MissionTaskStatus::Running;
            task.worktree_hibernated = false;
        }
        task.updated_at = now;
        board.updated_at = now;
        let _ = self.save_mission_board(parent_chat_id, &board).await;
    }

    /// Restores a task to its pre-bind snapshot while preserving any guardrail pause status
    /// recorded on the board during a rejected delegation.
    pub(super) async fn rollback_worker_binding(
        &self,
        parent_chat_id: &str,
        previous: &MissionTask,
    ) {
        let Ok(Some(mut board)) = self.fetch_mission_board(parent_chat_id).await else {
            return;
        };
        let Some(task) = board.task_mut(&previous.id) else {
            return;
        };
        *task = previous.clone();
        board.updated_at = Utc::now();
        let _ = self.save_mission_board(parent_chat_id, &board).await;
    }

    /// Tracks a new turn dispatched via `send_message` to an existing bound mission worker.
    pub(super) async fn note_worker_message_dispatched(
        &self,
        parent_chat_id: &str,
        child_chat_id: &str,
    ) {
        let Ok(Some(mut board)) = self.fetch_mission_board(parent_chat_id).await else {
            return;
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
            let _ = self.save_mission_board(parent_chat_id, &board).await;
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DispatchCrew {
    preset: zeron_proto::CrewPreset,
    harnesses: Vec<DispatchHarness>,
    pub(super) max_depth: u8,
    // ListCrew already resolves chat > preset > global, leaving Inherit live.
    #[serde(default)]
    worker_access: zeron_proto::WorkerAccessPolicy,
}

#[derive(Deserialize)]
struct DispatchHarness {
    harness: HarnessId,
    connected: bool,
    headroom: String,
}

impl DispatchCrew {
    pub(super) fn worker_ceiling(
        &self,
        role_name: &str,
        navigator_access: zeron_proto::AccessMode,
    ) -> zeron_proto::AccessMode {
        self.preset
            .role_spec(role_name)
            .and_then(|spec| spec.worker_access)
            .unwrap_or(self.worker_access)
            .resolve(navigator_access)
    }

    pub(super) fn configure(
        &self,
        args: &mut super::CreateChatArgs,
        implementer_harness: Option<HarnessId>,
    ) -> anyhow::Result<()> {
        use zeron_proto::ExecutionTarget;
        let (role, role_name) = args
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(MissionRole::parse_with_name)
            .unwrap_or((MissionRole::Implementer, None));
        let effective_role = role_name.as_deref().unwrap_or(role.as_str());
        let spec = self.preset.role_spec(effective_role);
        anyhow::ensure!(
            spec.is_none_or(|r| r.enabled),
            "Role {effective_role} is disabled in {}. Choose an enabled role from list_crew.",
            self.preset.name
        );
        let preferred = spec.map(|r| r.preferred.as_slice()).unwrap_or_default();
        let id = if let Some(raw) = &args.harness {
            let id = super::parse_enum("harness", raw).map_err(anyhow::Error::msg)?;
            anyhow::ensure!(
                self.preset.allows_harness(id),
                "Harness {raw} is disallowed by {}. Choose an allowed harness from list_crew.",
                self.preset.name
            );
            id
        } else {
            self.harnesses.iter()
                .filter(|h| h.connected && self.preset.allows_harness(h.harness))
                .filter(|h| args.cloud != Some(true) || super::CLOUD_HARNESSES.contains(&h.harness))
                .min_by_key(|h| {
                    let avoid_same_harness = role == MissionRole::Reviewer
                        && self.preset.cross_harness_review
                        && implementer_harness.is_some_and(|ih| ih == h.harness);
                    let rank = preferred.iter().position(|t| t.harness == h.harness);
                    let headroom = match h.headroom.as_str() {
                        "healthy" => 0,
                        "low" => 2,
                        "exhausted" => 3,
                        _ => 1,
                    };
                    (h.harness == HarnessId::Mock, avoid_same_harness, rank.is_none(), headroom == 3,
                        rank.unwrap_or(usize::MAX), headroom)
                })
                .ok_or_else(|| anyhow::anyhow!("No connected harness allowed by {}. Connect a provider or edit the crew in Navigator settings.",self.preset.name))?
                .harness
        };
        args.harness = Some(id.as_str().to_owned());
        let target = preferred.iter().find(|t| t.harness == id);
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
        if args.device.is_none() && args.cloud.is_none() {
            match target
                .map(|t| &t.target)
                .unwrap_or(&self.preset.default_target)
            {
                ExecutionTarget::Cloud => args.cloud = Some(true),
                ExecutionTarget::Device { device_id } => args.device = Some(device_id.clone()),
                ExecutionTarget::SameHost => {}
            }
        }
        if !role.is_read_only()
            && args.isolation.is_none()
            && let Some(spec) = spec
            && spec.default_isolation != TaskIsolation::Auto
        {
            args.isolation = Some(spec.default_isolation);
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
        crew.configure(&mut args, None).unwrap();
        assert_eq!(args.harness.as_deref(), Some("codex"));
        assert_eq!(args.model.as_deref(), Some("example"));
        assert_eq!(args.reasoning.as_deref(), Some("xhigh"));
        assert_eq!(args.isolation, Some(TaskIsolation::Worktree));
        assert_eq!(args.cloud, Some(true));
        let mut explicit =
            serde_json::from_value(json!({"harness":"codex","model":"custom","cloud":false}))
                .unwrap();
        crew.configure(&mut explicit, None).unwrap();
        assert_eq!(explicit.cloud, Some(false));
        assert_eq!(explicit.model.as_deref(), Some("custom"));
        assert_eq!(explicit.reasoning.as_deref(), Some("xhigh"));
        for raw in [json!({"role":"tester"}), json!({"harness":"cursor"})] {
            assert!(
                crew.configure(&mut serde_json::from_value(raw).unwrap(), None)
                    .is_err()
            );
        }
        crew.preset.roles.clear();
        let mut fallback = serde_json::from_value(json!({})).unwrap();
        crew.configure(&mut fallback, None).unwrap();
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
        crew.configure(&mut args, None).unwrap();
        assert_eq!(args.harness.as_deref(), Some("claude-code"));
        assert_eq!(args.model.as_deref(), Some("opus"));
        assert_eq!(args.reasoning.as_deref(), Some("high"));
        assert_eq!(args.isolation, Some(TaskIsolation::Worktree));
        assert_eq!(
            crew.worker_ceiling("ui-and-visual-specialist", zeron_proto::AccessMode::Supervised),
            zeron_proto::AccessMode::FullAccess
        );
        let mut disabled = serde_json::from_value(json!({"role":"blocked-specialist"})).unwrap();
        assert!(crew.configure(&mut disabled, None).is_err());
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
            .configure(&mut args_cross, Some(HarnessId::Codex))
            .unwrap();
        assert_eq!(args_cross.harness.as_deref(), Some("claude-code"));

        let mut args_same = serde_json::from_value(json!({"role":"reviewer"})).unwrap();
        make_crew(false)
            .configure(&mut args_same, Some(HarnessId::Codex))
            .unwrap();
        assert_eq!(args_same.harness.as_deref(), Some("codex"));
    }
}
