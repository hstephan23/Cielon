//! Engine RPC handlers for Cielon Navigator:
//! - Settings & Crew Presets (`GetNavigatorSettings`, `SetNavigatorSettings`, `ListCrew`)
//! - Mission Board (`GetMissionBoard`, `WatchMissionBoard`, `UpsertMissionBoard`)
//! - Landing, Discard & Restore (`LandMissionTask`, `DiscardMissionTask`, `RestoreMissionWorktree`, `ExportGitBundle`)
//! - Guardrail Pause Recovery (`ContinueNavigator`)

use std::path::Path;

use chrono::Utc;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use zeron_proto::{
    ChatConfig, ChatKind, CrewPreset, MissionBoard, MissionRole, MissionStatus, MissionTask,
    MissionTaskStatus, NavigatorConfig, NavigatorSettings, ReviewVerdict, SandboxLevel,
};
use zeron_rpc::{RpcError, RpcReply, methods, parse_params};

use super::EngineRpc;
use crate::navigator::{
    CrewHarnessDetails, CrewHarnessStatus, CrewModelInfo, CrewSnapshot, HeadroomTier,
    NavigatorStore, NavigatorWritePhase, apply_guardrail_pause, chat_depth,
    check_dispatch_guardrails, navigator_write_phase, root_navigator_chat, tree_spent_usd,
};
use crate::repos::LandOutcome;

fn check_worker_registration(
    preset: &CrewPreset,
    tasks: &[MissionTask],
    open_children: &[&str],
    child_id: &str,
    config: Option<&ChatConfig>,
) -> Result<Option<String>, String> {
    // The board supplies role bindings. Only open delegations consume thread slots.
    let binding = |id: &str| {
        tasks.iter().find_map(|task| {
            if task.reviewer_chat_id.as_deref() == Some(id) {
                Some((task, MissionRole::Reviewer))
            } else if task.worker_chat_id.as_deref() == Some(id) {
                Some((task, task.role))
            } else {
                None
            }
        })
    };
    let matching = binding(child_id);
    let role = matching.map_or(MissionRole::Implementer, |(_, role)| role);
    if role.is_read_only() && config.map(|c| c.sandbox) != Some(SandboxLevel::ReadOnly) {
        return Err(format!(
            "Cannot register {} worker without a read-only sandbox.",
            role.as_str()
        ));
    }
    let active = open_children
        .iter()
        .filter(|id| binding(id).map_or(MissionRole::Implementer, |(_, role)| role) == role)
        .count();
    let harness = config
        .map(|c| c.harness)
        .or_else(|| matching.and_then(|(task, _)| task.harness))
        .ok_or("Cannot verify worker harness for crew registration")?;
    crate::navigator::check_crew_harness_and_role_limits(preset, harness, role.as_str(), active)?;
    Ok(matching.map(|(task, _)| task.id.clone()))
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

impl EngineRpc {
    pub(super) fn navigator_store(&self) -> NavigatorStore {
        self.sessions
            .navigator()
            .unwrap_or_else(|| NavigatorStore::open(self.repos.data_dir()))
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
                board.updated_at = Utc::now();
                if board.mission_id.trim().is_empty() {
                    board.mission_id = format!("m-{}", &uuid::Uuid::new_v4().to_string()[..8]);
                }
                self.doc_host
                    .set_mission_board(&p.chat_id, &board)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                self.navigator_store().notify_mission_changed(&p.chat_id);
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

    pub(super) fn check_navigator_guardrails_on_register(
        &self,
        parent_chat_id: &str,
        child_chat_id: &str,
    ) -> Result<(), RpcError> {
        let chats = self
            .workspace
            .read_chats()
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let Some(root_nav) = root_navigator_chat(&chats, parent_chat_id) else {
            return Ok(());
        };
        let store = self.navigator_store();
        let eff = store.effective(root_nav.navigator.as_deref());
        let caller_depth = chat_depth(&chats, parent_chat_id);
        let held = self.sessions.delegations().held();
        // Re-registering the same child replaces its existing delegation in register().
        let open_children: Vec<_> = held
            .iter()
            .filter(|t| {
                t.is_open()
                    && t.child_chat_id != child_chat_id
                    && root_navigator_chat(&chats, &t.parent_chat_id)
                        .is_some_and(|r| r.id == root_nav.id)
            })
            .map(|t| t.child_chat_id.as_str())
            .collect();
        let active_workers = open_children.len() as u32;
        let spent_usd = tree_spent_usd(&chats, &root_nav.id);
        let mut board = self
            .doc_host
            .mission_board(&root_nav.id)
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        let tasks = board
            .as_ref()
            .map(|b| b.tasks.as_slice())
            .unwrap_or_default();
        let config = chats
            .iter()
            .find(|chat| chat.id == child_chat_id)
            .and_then(|chat| chat.config.as_ref());
        let matching_task_id = check_worker_registration(
            &eff.crew_preset,
            tasks,
            &open_children,
            child_chat_id,
            config,
        )
        .map_err(RpcError::Failed)?;
        if let Err(reason) = check_dispatch_guardrails(
            &eff,
            board.as_ref(),
            active_workers,
            caller_depth,
            spent_usd,
            matching_task_id.as_deref(),
        ) {
            if let Some(mut b) = board.take() {
                apply_guardrail_pause(&mut b, reason.clone());
                let _ = self.doc_host.set_mission_board(&root_nav.id, &b);
                store.notify_mission_changed(&root_nav.id);
            }
            return Err(RpcError::Failed(format!(
                "Navigator paused by guardrail ({reason:?}). Ask the user to Continue or adjust guardrails before dispatching more work."
            )));
        }
        Ok(())
    }

    pub(super) async fn sweep_navigator_worktrees_on_archive(&self, chat_id: &str) {
        let Ok(Some(chat)) = self.workspace.chat(chat_id) else {
            return;
        };
        if !chat.is_navigator() {
            return;
        }
        let Ok(Some(mut board)) = self.doc_host.mission_board(chat_id) else {
            return;
        };
        let mut changed = false;
        for task in &mut board.tasks {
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
            let allow_unmerged = task.status == MissionTaskStatus::Cancelled;
            if self
                .repos
                .storage()
                .hibernate_ephemeral(Path::new(path), allow_unmerged)
                .await
                .unwrap_or(false)
            {
                task.worktree_hibernated = true;
                changed = true;
            }
        }
        if changed {
            board.updated_at = Utc::now();
            let _ = self.doc_host.set_mission_board(chat_id, &board);
            self.navigator_store().notify_mission_changed(chat_id);
        }
    }

    async fn build_crew_snapshot(&self, chat_id: Option<&str>) -> Result<CrewSnapshot, RpcError> {
        let store = self.navigator_store();
        let settings = store.settings();
        let chat = chat_id.and_then(|id| self.workspace.chat(id).ok().flatten());
        let eff = store.effective(chat.as_ref().and_then(|c| c.navigator.as_deref()));
        let navigator_access = chat
            .as_ref()
            .and_then(|c| c.config.as_ref())
            .map(|config| config.access)
            .unwrap_or(zeron_proto::AccessMode::AutoAcceptEdits);
        let resolved_worker_access = Some(eff.resolve_worker_access(None, navigator_access));
        let accounts = self.agent_accounts.list(false).await.unwrap_or_default();
        let mut harnesses = Vec::new();
        for info in self.registry.descriptors() {
            let matching: Vec<_> = accounts
                .accounts
                .iter()
                .filter(|a| a.harness == info.id && a.active)
                .collect();
            let connected = info.installed
                && (!matching.is_empty()
                    || !accounts.accounts.iter().any(|a| a.harness == info.id));
            let mut max_used: Option<(f32, String)> = None;
            for acc in &matching {
                for w in &acc.usage_windows {
                    if max_used.as_ref().is_none_or(|(u, _)| w.used_fraction > *u) {
                        max_used = Some((w.used_fraction, w.label.clone()));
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
                    connected,
                    headroom,
                    headroom_note,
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
        let nav_chat = self
            .workspace
            .chat(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {}", p.chat_id)))?;
        let target_cwd = nav_chat
            .cwd
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| RpcError::Failed("Navigator chat has no workspace folder".into()))?
            .to_string();
        let store = self.navigator_store();
        let eff = store.effective(nav_chat.navigator.as_deref());
        let mut board = self
            .doc_host
            .mission_board(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("No Mission Board recorded for this chat".into()))?;
        let task_idx = board
            .tasks
            .iter()
            .position(|t| t.id == p.task_id)
            .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
        let task_snapshot: MissionTask = board.tasks[task_idx].clone();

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
            let wt_path = task_snapshot.worktree_path.clone().or_else(|| {
                task_snapshot
                    .worker_chat_id
                    .as_deref()
                    .and_then(|cid| self.workspace.chat(cid).ok().flatten())
                    .and_then(|c| c.cwd)
            });
            let same_checkout = wt_path.as_deref().is_none_or(|p| {
                Path::new(p).canonicalize().ok() == Path::new(&target_cwd).canonicalize().ok()
            });
            if same_checkout {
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
                    ensure_fresh_review(&task_snapshot, &head)?;
                }
                board.tasks[task_idx].status = MissionTaskStatus::Landed;
                board.tasks[task_idx].landed_commit = if head.is_empty() {
                    None
                } else {
                    Some(head.clone())
                };
                board.tasks[task_idx].updated_at = Utc::now();
                board.updated_at = Utc::now();
                self.doc_host
                    .set_mission_board(&p.chat_id, &board)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                store.notify_mission_changed(&p.chat_id);
                let write_unlocked = self.navigator_write_unlocked(&p.chat_id, eff.write_policy, &board);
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
            let wt_path = wt_path.unwrap();
            let head = self
                .repos
                .commit_all_if_dirty(Path::new(&wt_path), &commit_msg)
                .await
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            let branch = task_snapshot.branch.clone().unwrap_or_else(|| head.clone());
            (branch, head, Some(wt_path))
        };

        // Enforce fresh cross-harness Reviewer approval against exact worker HEAD SHA when required.
        if eff.require_reviewer && !p.skip_review_check && !task_snapshot.role.is_read_only() {
            ensure_fresh_review(&task_snapshot, &head_sha)?;
        }

        board.tasks[task_idx].status = MissionTaskStatus::Landing;
        board.tasks[task_idx].head_commit = Some(head_sha.clone());
        board.tasks[task_idx].updated_at = Utc::now();
        let _ = self.doc_host.set_mission_board(&p.chat_id, &board);
        store.notify_mission_changed(&p.chat_id);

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
                let hibernated = match local_wt_path.as_deref() {
                    Some(wt) => self
                        .repos
                        .storage()
                        .hibernate_ephemeral(Path::new(wt), false)
                        .await
                        .unwrap_or(false),
                    None => false,
                };
                let task = &mut board.tasks[task_idx];
                task.status = MissionTaskStatus::Landed;
                task.landed_commit = Some(commit_sha.clone());
                task.diff_added = diff_added;
                task.diff_removed = diff_removed;
                task.worktree_hibernated = hibernated;
                task.last_error = None;
                task.updated_at = Utc::now();
                board.updated_at = Utc::now();
                self.doc_host
                    .set_mission_board(&p.chat_id, &board)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                store.notify_mission_changed(&p.chat_id);
                let write_unlocked = self.navigator_write_unlocked(&p.chat_id, eff.write_policy, &board);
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
                let task = &mut board.tasks[task_idx];
                task.status = MissionTaskStatus::FixRequested;
                task.last_error =
                    Some(format!("Merge conflict in {}: {details}", files.join(", ")));
                task.updated_at = Utc::now();
                board.updated_at = Utc::now();
                self.doc_host
                    .set_mission_board(&p.chat_id, &board)
                    .map_err(|e| RpcError::Failed(e.to_string()))?;
                store.notify_mission_changed(&p.chat_id);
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
        let store = self.navigator_store();
        let mut board = self
            .doc_host
            .mission_board(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("No Mission Board recorded for this chat".into()))?;
        let task_idx = board
            .tasks
            .iter()
            .position(|t| t.id == p.task_id)
            .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
        if let Some(worker_chat_id) = board.tasks[task_idx].worker_chat_id.as_deref() {
            crate::delegation::interrupt(&self.doc_host, worker_chat_id);
        }
        let hibernated = match board.tasks[task_idx].worktree_path.as_deref() {
            Some(wt) => self
                .repos
                .storage()
                .hibernate_ephemeral(Path::new(wt), true)
                .await
                .unwrap_or(false),
            None => false,
        };
        let task = &mut board.tasks[task_idx];
        task.status = MissionTaskStatus::Cancelled;
        task.worktree_hibernated = hibernated;
        if let Some(reason) = p.reason {
            task.last_error = Some(reason);
        }
        task.updated_at = Utc::now();
        board.updated_at = Utc::now();
        self.doc_host
            .set_mission_board(&p.chat_id, &board)
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        store.notify_mission_changed(&p.chat_id);
        Ok(json!({
            "ok": true,
            "hibernated": hibernated,
        }))
    }

    async fn continue_navigator(&self, p: ContinueNavigatorParams) -> Result<Value, RpcError> {
        let store = self.navigator_store();
        let chat = self
            .workspace
            .chat(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed(format!("no such chat: {}", p.chat_id)))?;
        let mut nav_cfg = chat
            .navigator
            .as_deref()
            .cloned()
            .unwrap_or_else(NavigatorConfig::default);
        let eff = store.effective(Some(&nav_cfg));
        if let Some(extra) = p.extra_retries {
            nav_cfg.max_retries_per_task = Some((eff.max_retries_per_task + extra).clamp(1, 10));
        }
        if let Some(extra) = p.extra_concurrency {
            nav_cfg.max_concurrent_workers =
                Some((eff.max_concurrent_workers + extra).clamp(1, 12));
        }
        if let Some(extra) = p.extra_budget_usd
            && extra.is_finite()
            && extra > 0.0
        {
            nav_cfg.soft_budget_usd = Some(eff.soft_budget_usd.unwrap_or(0.0) + extra);
        }
        self.workspace
            .set_chat_navigator(&p.chat_id, ChatKind::Navigator, Some(&nav_cfg))
            .map_err(|e| RpcError::Failed(e.to_string()))?;

        if let Ok(Some(mut board)) = self.doc_host.mission_board(&p.chat_id) {
            board.status = MissionStatus::Active;
            board.pause_reason = None;
            if let Some(extra) = p.extra_retries {
                for t in &mut board.tasks {
                    if t.max_attempts > 0 {
                        t.max_attempts = (t.max_attempts + extra).min(10);
                    }
                }
            }
            board.updated_at = Utc::now();
            self.doc_host
                .set_mission_board(&p.chat_id, &board)
                .map_err(|e| RpcError::Failed(e.to_string()))?;
            store.notify_mission_changed(&p.chat_id);
        }

        let note = p
            .note
            .unwrap_or_else(|| "User approved continuing the Navigator mission past the guardrail pause. Resume remaining work.".into());
        let msg_id = format!("nav-continue-{}", uuid::Uuid::new_v4());
        let _ = self.doc_host.deliver_wake(&p.chat_id, &msg_id, &note).await;
        Ok(json!({ "ok": true, "navigator": nav_cfg }))
    }

    async fn restore_mission_worktree(
        &self,
        p: RestoreMissionWorktreeParams,
    ) -> Result<Value, RpcError> {
        let store = self.navigator_store();
        let mut board = self
            .doc_host
            .mission_board(&p.chat_id)
            .map_err(|e| RpcError::Failed(e.to_string()))?
            .ok_or_else(|| RpcError::Failed("No Mission Board recorded for this chat".into()))?;
        let task_idx = board
            .tasks
            .iter()
            .position(|t| t.id == p.task_id)
            .ok_or_else(|| RpcError::Failed(format!("No mission task '{}'", p.task_id)))?;
        let wt_path = board.tasks[task_idx]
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
        board.tasks[task_idx].worktree_path = Some(restored_str.clone());
        board.tasks[task_idx].worktree_hibernated = false;
        board.tasks[task_idx].updated_at = Utc::now();
        board.updated_at = Utc::now();
        self.doc_host
            .set_mission_board(&p.chat_id, &board)
            .map_err(|e| RpcError::Failed(e.to_string()))?;
        store.notify_mission_changed(&p.chat_id);
        Ok(json!({
            "ok": true,
            "path": restored_str,
        }))
    }
}

fn ensure_fresh_review(task: &MissionTask, head_sha: &str) -> Result<(), RpcError> {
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
    fn unbound_open_delegation_consumes_implementer_slot() {
        let mut preset = NavigatorSettings::default().resolve_preset(None);
        preset
            .roles
            .iter_mut()
            .find(|r| r.role == "implementer")
            .unwrap()
            .max_threads = Some(1);
        let cfg = config(SandboxLevel::WorkspaceWrite);
        let tasks = [MissionTask {
            worker_chat_id: Some("new".into()),
            reviewer_chat_id: Some("reviewer".into()),
            ..Default::default()
        }];
        let check =
            |open: &[&str]| check_worker_registration(&preset, &tasks, open, "new", Some(&cfg));
        assert!(check(&["reviewer"]).is_ok());
        assert!(check(&["unbound"]).unwrap_err().contains("maxThreads=1"));
    }
}
