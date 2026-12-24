use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use cielon_doc::{MessagePart, MessageRole, MessageStatus, SessionCommandPayload};
use cielon_proto::{
    Chat, CohortDisposition, CompletionWake, DelegatedInput, DelegatedStatus, DelegatedTask, DelegatedTaskView,
    DelegationBaseline, DelegationMode, DeliveryState, DoneStatus, HarnessId, MissionStatus, MissionTask,
    MissionTaskStatus, SandboxLevel, Session, SessionStatus, WaitingKind, WaitingOn, WakeItem, WakeKind,
    WakeNotice, delegation,
};

use crate::doc_host::DocHost;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

const RESULT_LIMIT: usize = 12_000;
const KEEP_SETTLED: chrono::Duration = chrono::Duration::days(3);
const KEEP_PER_PARENT: usize = 100;
const HOLDS_MACHINE: chrono::Duration = chrono::Duration::minutes(30);
const QUESTION_RETRY: Duration = Duration::from_millis(500);
const MAX_WAKE_TRIES: u32 = 8;

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub coalesce: Duration,
    pub question_grace: Duration,
    pub tick: Duration,
    pub reply_local: Duration,
    pub reply_remote: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            coalesce: Duration::from_millis(800),
            question_grace: Duration::from_secs(5),
            tick: Duration::from_secs(5),
            reply_local: Duration::from_secs(5),
            reply_remote: Duration::from_secs(120),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewTask {
    pub parent_chat_id: String,
    pub parent_turn_id: String,
    pub child_chat_id: String,
    pub target_device_id: String,
    pub message_id: String,
    pub harness: HarnessId,
    pub model: Option<String>,
    pub title: String,
    pub mode: DelegationMode,
    pub completion_wake: CompletionWake,
    pub baseline: DelegationBaseline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedSlotCommand {
    pub child_chat_id: String,
    pub payload: SessionCommandPayload,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_owner_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_task_id: Option<String>,
    #[serde(default)]
    pub is_reviewer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_share_chat_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct State {
    tasks: Vec<DelegatedTask>,
    stopped: Vec<(String, String)>,
    #[serde(default)]
    queued_commands: HashMap<String, QueuedSlotCommand>,
}

#[derive(Clone)]
pub struct Delegations {
    inner: Arc<Store>,
}

struct Store {
    path: PathBuf,
    state: Mutex<State>,
    changed: tokio::sync::watch::Sender<u64>,
    timing: Mutex<Timing>,
    finalizing: Mutex<HashSet<String>>,
    waking: Mutex<HashSet<String>>,
    backoff: Mutex<HashMap<String, (u32, tokio::time::Instant)>>,
    asked: Mutex<HashMap<String, tokio::time::Instant>>,
    last_live: Mutex<HashMap<String, DateTime<Utc>>>,
    stalled: Mutex<HashMap<String, DateTime<Utc>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Delegations {
    pub fn open(store_root: &Path) -> Self {
        let path = store_root.join("delegated-tasks.json");
        let mut state: State = std::fs::read(&path)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(state) => Some(state),
                Err(error) => {
                    tracing::error!(%error, "delegated tasks couldn't be read; starting over");
                    None
                }
            })
            .unwrap_or_default();
        for task in &mut state.tasks {
            if task.is_open() {
                task.mode = DelegationMode::Async;
            }
        }
        Self {
            inner: Arc::new(Store {
                path,
                state: Mutex::new(state),
                changed: tokio::sync::watch::channel(0).0,
                timing: Mutex::new(Timing::default()),
                finalizing: Mutex::default(),
                waking: Mutex::default(),
                backoff: Mutex::default(),
                asked: Mutex::default(),
                last_live: Mutex::default(),
                stalled: Mutex::default(),
            }),
        }
    }

    #[doc(hidden)]
    pub fn set_timing(&self, timing: Timing) {
        *lock(&self.inner.timing) = timing;
        self.inner.changed.send_modify(|n| *n += 1);
    }

    fn timing(&self) -> Timing {
        *lock(&self.inner.timing)
    }

    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let out = {
            let mut state = lock(&self.inner.state);
            let out = change(&mut state);
            prune(&mut state);
            let written = serde_json::to_vec(&*state)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let tmp = self.inner.path.with_extension("json.tmp");
                    std::fs::write(&tmp, bytes)?;
                    std::fs::rename(&tmp, &self.inner.path)
                });
            if let Err(error) = written {
                tracing::error!(%error, "delegated tasks weren't saved");
            }
            out
        };
        self.inner.changed.send_modify(|n| *n += 1);
        out
    }

    fn update_task<T>(&self, task_id: &str, change: impl FnOnce(&mut DelegatedTask) -> T) -> Option<T> {
        self.update(|state| {
            let task = state.tasks.iter_mut().find(|t| t.task_id == task_id)?;
            task.updated_at = Utc::now();
            Some(change(task))
        })
    }

    pub fn nudge(&self) {
        self.inner.changed.send_modify(|n| *n += 1);
    }

    pub fn register(&self, new: NewTask) -> Result<DelegatedTask, String> {
        self.register_with_slot(new, false)
    }

    pub fn register_with_slot(
        &self,
        new: NewTask,
        awaiting_slot: bool,
    ) -> Result<DelegatedTask, String> {
        self.update(|state| {
            let turn = (new.parent_chat_id.clone(), new.parent_turn_id.clone());
            if state.stopped.contains(&turn) {
                return Err("This turn was stopped: it starts no more work".to_owned());
            }
            let now = Utc::now();
            let mut superseded_ids = Vec::new();
            for old in state.tasks.iter_mut().filter(|t| {
                t.parent_chat_id == new.parent_chat_id && t.child_chat_id == new.child_chat_id && t.holds_parent()
            }) {
                old.delivery_state = DeliveryState::Disposed;
                old.awaiting_slot = false;
                old.updated_at = now;
                if !old.status.is_settled() {
                    old.status = DelegatedStatus::Cancelled;
                    old.settled_at = Some(now);
                }
                superseded_ids.push(old.task_id.clone());
            }
            for id in superseded_ids {
                state.queued_commands.remove(&id);
            }
            let task = DelegatedTask {
                task_id: uuid::Uuid::new_v4().to_string(),
                parent_chat_id: new.parent_chat_id,
                parent_turn_id: new.parent_turn_id,
                child_chat_id: new.child_chat_id,
                target_device_id: new.target_device_id,
                message_id: new.message_id,
                harness: new.harness,
                model: new.model,
                title: new.title,
                mode: new.mode,
                status: DelegatedStatus::Queued,
                completion_wake: new.completion_wake,
                delivery_state: DeliveryState::Pending,
                delivery_message_id: None,
                baseline: new.baseline,
                saw_active: false,
                awaiting_slot,
                created_at: now,
                updated_at: now,
                settled_at: None,
                result: None,
                input: None,
            };
            state.tasks.push(task.clone());
            Ok(task)
        })
    }

    pub fn attach_slot_command(
        &self,
        parent: &str,
        task_id: &str,
        cmd: QueuedSlotCommand,
    ) -> Result<bool, String> {
        self.update(|state| {
            let Some(task) = state
                .tasks
                .iter_mut()
                .find(|t| t.task_id == task_id && t.parent_chat_id == parent)
            else {
                return Ok(false);
            };
            if !task.is_open() {
                return Err("Delegated task is no longer open".to_owned());
            }
            if !task.awaiting_slot {
                return Err("Delegated task is not awaiting a worker slot".to_owned());
            }
            if cmd.child_chat_id != task.child_chat_id {
                return Err("Queued slot command childChatId does not match delegated task".to_owned());
            }
            task.updated_at = Utc::now();
            state.queued_commands.insert(task_id.to_owned(), cmd);
            Ok(true)
        })
    }

    pub fn take_slot_command(&self, task_id: &str) -> Option<QueuedSlotCommand> {
        self.update(|state| state.queued_commands.remove(task_id))
    }

    pub fn promote_slot_task(&self, task_id: &str) -> Option<QueuedSlotCommand> {
        self.promote_slot_task_with_baseline(task_id, None)
    }

    pub fn promote_slot_task_with_baseline(
        &self,
        task_id: &str,
        baseline: Option<DelegationBaseline>,
    ) -> Option<QueuedSlotCommand> {
        self.update(|state| {
            let idx = state
                .tasks
                .iter()
                .position(|t| t.task_id == task_id && t.is_open() && t.awaiting_slot)?;
            let cmd = state.queued_commands.remove(task_id)?;
            let task = &mut state.tasks[idx];
            task.awaiting_slot = false;
            if let Some(baseline) = baseline {
                task.baseline = baseline;
            }
            task.updated_at = Utc::now();
            Some(cmd)
        })
    }

    pub(crate) fn awaiting_slot_commands_snapshot(&self) -> HashMap<String, Option<String>> {
        lock(&self.inner.state)
            .queued_commands
            .iter()
            .map(|(id, cmd)| (id.clone(), cmd.mission_owner_id.clone()))
            .collect()
    }

    pub fn of_parent(&self, parent: &str) -> Vec<DelegatedTask> {
        lock(&self.inner.state)
            .tasks
            .iter()
            .filter(|t| t.parent_chat_id == parent)
            .cloned()
            .collect()
    }

    pub fn views(&self, parent: &str, sessions: &[Session]) -> Vec<DelegatedTaskView> {
        let now = Utc::now();
        let stopped = lock(&self.inner.state).stopped.clone();
        self.of_parent(parent)
            .into_iter()
            .map(|task| DelegatedTaskView {
                cohort: if stopped.contains(&(task.parent_chat_id.clone(), task.parent_turn_id.clone())) {
                    CohortDisposition::Stopped
                } else {
                    CohortDisposition::Open
                },
                unreachable: task.is_open()
                    && task.status != DelegatedStatus::Queued
                    && row_of(sessions, &task)
                        .is_none_or(|row| cielon_proto::view::session_stale(row, now)),
                task,
            })
            .collect()
    }

    fn owned(&self, parent: &str, task_id: &str) -> Option<DelegatedTask> {
        self.of_parent(parent).into_iter().find(|t| t.task_id == task_id)
    }

    pub fn cancel(&self, parent: &str, task_id: &str) -> Option<DelegatedTask> {
        self.owned(parent, task_id)?;
        self.update(|state| {
            let task = state.tasks.iter_mut().find(|t| t.task_id == task_id)?;
            let before = task.clone();
            if !task.status.is_settled() {
                task.status = DelegatedStatus::Cancelled;
                task.settled_at = Some(Utc::now());
            }
            task.awaiting_slot = false;
            task.delivery_state = DeliveryState::Acknowledged;
            task.updated_at = Utc::now();
            state.queued_commands.remove(task_id);
            Some(before)
        })
    }

    pub fn discard(&self, parent: &str, task_id: &str) -> bool {
        self.owned(parent, task_id).is_some()
            && self.update(|state| {
                state.queued_commands.remove(task_id);
                let before = state.tasks.len();
                state.tasks.retain(|t| t.task_id != task_id);
                state.tasks.len() != before
            })
    }

    /// Cancels and unqueues any open delegated tasks associated with a discarded MissionBoard task
    /// (matched either by queued slot metadata or by child chat id) so an `awaiting_slot` task
    /// cannot later promote and launch after the board task was cancelled.
    pub fn cancel_for_mission_task(
        &self,
        mission_owner_id: &str,
        mission_task_id: &str,
        child_chat_ids: &[&str],
    ) -> usize {
        self.update(|state| {
            let now = Utc::now();
            let mut matched_ids = Vec::new();
            for task in state.tasks.iter_mut() {
                if !task.is_open() {
                    continue;
                }
                let matches_queued = state.queued_commands.get(&task.task_id).is_some_and(|cmd| {
                    cmd.mission_owner_id.as_deref() == Some(mission_owner_id)
                        && cmd.mission_task_id.as_deref() == Some(mission_task_id)
                });
                let matches_child = child_chat_ids.contains(&task.child_chat_id.as_str());
                if matches_queued || matches_child {
                    task.status = DelegatedStatus::Cancelled;
                    task.settled_at = Some(now);
                    task.awaiting_slot = false;
                    task.delivery_state = DeliveryState::Disposed;
                    task.updated_at = now;
                    matched_ids.push(task.task_id.clone());
                }
            }
            for id in &matched_ids {
                state.queued_commands.remove(id);
            }
            matched_ids.len()
        })
    }

    pub fn make_async(&self, parent: &str, task_id: &str) -> bool {
        self.owned(parent, task_id).is_some()
            && self
                .update_task(task_id, |task| task.mode = DelegationMode::Async)
                .is_some()
    }

    pub fn acknowledge(&self, parent: &str, task_id: &str, status: Option<DelegatedStatus>) -> bool {
        self.owned(parent, task_id).is_some()
            && self
                .update_task(task_id, |task| {
                    if !task.status.is_settled() {
                        task.status = status.filter(|s| s.is_settled()).unwrap_or(DelegatedStatus::Completed);
                        task.settled_at = Some(Utc::now());
                    }
                    if task.delivery_state == DeliveryState::Pending {
                        task.delivery_state = DeliveryState::Acknowledged;
                    }
                })
                .is_some()
    }

    pub fn stop_parent(&self, parent: &str, current_turn: Option<&str>) -> Vec<DelegatedTask> {
        let held = current_turn.is_some()
            || lock(&self.inner.state)
                .tasks
                .iter()
                .any(|t| t.parent_chat_id == parent && t.holds_parent());
        if !held {
            return Vec::new();
        }
        self.update(|state| {
            let now = Utc::now();
            let mut turns: HashSet<String> = current_turn.map(str::to_owned).into_iter().collect();
            let mut open = Vec::new();
            let mut removed_ids = Vec::new();
            for task in state
                .tasks
                .iter_mut()
                .filter(|t| t.parent_chat_id == parent && t.holds_parent())
            {
                turns.insert(task.parent_turn_id.clone());
                if task.is_open() {
                    open.push(task.clone());
                    task.status = DelegatedStatus::Cancelled;
                    task.settled_at = Some(now);
                }
                task.awaiting_slot = false;
                task.delivery_state = DeliveryState::Disposed;
                task.updated_at = now;
                removed_ids.push(task.task_id.clone());
            }
            for id in removed_ids {
                state.queued_commands.remove(&id);
            }
            for turn in turns {
                let key = (parent.to_owned(), turn);
                if !state.stopped.contains(&key) {
                    state.stopped.push(key);
                }
            }
            open
        })
    }

    pub fn waiting_on(&self, parent: &str) -> Option<Vec<WaitingOn>> {
        let state = lock(&self.inner.state);
        let mut held = state
            .tasks
            .iter()
            .filter(|t| t.parent_chat_id == parent && t.holds_parent())
            .peekable();
        held.peek()?;
        Some(
            held.filter(|t| t.is_open())
                .map(|t| WaitingOn {
                    id: t.task_id.clone(),
                    kind: WaitingKind::SubagentChat,
                    label: t.title.clone(),
                    child_chat_id: Some(t.child_chat_id.clone()),
                    device_id: Some(t.target_device_id.clone()),
                    harness: Some(t.harness),
                    started_at: Some(t.created_at),
                })
                .collect(),
        )
    }

    fn parents(&self) -> HashSet<String> {
        lock(&self.inner.state)
            .tasks
            .iter()
            .filter(|t| t.holds_parent())
            .map(|t| t.parent_chat_id.clone())
            .collect()
    }

    pub(crate) fn held(&self) -> Vec<DelegatedTask> {
        lock(&self.inner.state)
            .tasks
            .iter()
            .filter(|t| t.holds_parent())
            .cloned()
            .collect()
    }

    pub(crate) fn held_for(&self, parent: &str) -> Vec<DelegatedTask> {
        lock(&self.inner.state)
            .tasks
            .iter()
            .filter(|t| t.parent_chat_id == parent && t.holds_parent())
            .cloned()
            .collect()
    }

    pub fn parents_expecting(&self, now: DateTime<Utc>) -> usize {
        let last_live = lock(&self.inner.last_live);
        lock(&self.inner.state)
            .tasks
            .iter()
            .filter(|t| {
                let fresh_at = last_live
                    .get(&t.task_id)
                    .copied()
                    .map_or(t.updated_at, |seen| t.updated_at.max(seen));
                t.holds_parent() && now - fresh_at < HOLDS_MACHINE
            })
            .map(|t| t.parent_chat_id.as_str())
            .collect::<HashSet<_>>()
            .len()
    }
}

fn prune(state: &mut State) {
    let cutoff = Utc::now() - KEEP_SETTLED;
    state.tasks.retain(|t| t.holds_parent() || t.updated_at > cutoff);
    let mut kept: HashMap<String, usize> = HashMap::new();
    let mut keep: Vec<bool> = state
        .tasks
        .iter()
        .rev()
        .map(|t| {
            let n = kept.entry(t.parent_chat_id.clone()).or_default();
            *n += 1;
            t.holds_parent() || *n <= KEEP_PER_PARENT
        })
        .collect();
    keep.reverse();
    let mut keep = keep.into_iter();
    state.tasks.retain(|_| keep.next().unwrap_or(true));
    let len = state.stopped.len();
    if len > 500 {
        state.stopped.drain(..len - 500);
    }
    let active_awaiting: HashSet<&str> = state
        .tasks
        .iter()
        .filter(|t| t.is_open() && t.awaiting_slot)
        .map(|t| t.task_id.as_str())
        .collect();
    state
        .queued_commands
        .retain(|task_id, _| active_awaiting.contains(task_id.as_str()));
}

fn row_of<'a>(sessions: &'a [Session], task: &DelegatedTask) -> Option<&'a Session> {
    sessions
        .iter()
        .find(|s| s.chat_id == task.child_chat_id && s.device_id == task.target_device_id)
}

pub fn baseline_of(sessions: &[Session], chat: &Chat) -> DelegationBaseline {
    sessions
        .iter()
        .find(|s| s.chat_id == chat.id && s.device_id == chat.device_id)
        .map(|s| DelegationBaseline {
            last_completed_turn: s.last_completed_turn.clone(),
            last_outcome_at: s.last_turn_outcome.map(|o| o.finished_at),
        })
        .unwrap_or_default()
}

fn evidence(task: &DelegatedTask, row: Option<&Session>, now: DateTime<Utc>) -> Option<DelegatedStatus> {
    let row = row?;
    if cielon_proto::view::session_stale(row, now) {
        return None;
    }
    let outcome = row
        .last_turn_outcome
        .filter(|o| task.baseline.last_outcome_at != Some(o.finished_at));
    match row.status {
        SessionStatus::Working => Some(DelegatedStatus::Running),
        SessionStatus::AwaitingInput => Some(DelegatedStatus::AwaitingInput),
        SessionStatus::Errored => (outcome.is_some() || task.saw_active).then_some(DelegatedStatus::Failed),
        SessionStatus::Idle if row.waiting.is_some() => cielon_proto::view::waiting(Some(row), now)
            .is_some()
            .then_some(DelegatedStatus::Running),
        SessionStatus::Idle => {
            if row.last_completed_turn.is_some() && row.last_completed_turn != task.baseline.last_completed_turn {
                return Some(DelegatedStatus::Completed);
            }
            let outcome = outcome?;
            match outcome.status {
                DoneStatus::Interrupted if outcome.resumes => None,
                DoneStatus::Interrupted => Some(DelegatedStatus::Cancelled),
                DoneStatus::Errored => Some(DelegatedStatus::Failed),
                DoneStatus::Completed => None,
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Supervisor {
    pub(crate) tasks: Delegations,
    pub(crate) sessions: SessionsEngine,
    pub(crate) doc_host: DocHost,
    pub(crate) workspace: WorkspaceHost,
    pub(crate) navigator: Option<crate::navigator::NavigatorStore>,
}

impl Supervisor {
    pub(crate) fn spawn(self) {
        let host = self.doc_host.clone();
        host.spawn_worker(self.run());
    }

    async fn run(self) {
        let mut rows = self.workspace.merged_sessions_watch(self.sessions.watch_sessions());
        let mut chats = self.workspace.watch_chats();
        let mut changed = self.tasks.inner.changed.subscribe();
        let mut wake = cielon_sync::wake::subscribe();
        let mut known: HashSet<String> = HashSet::new();
        self.redeliver().await;
        loop {
            let sessions = rows.borrow_and_update().clone();
            let chat_rows = chats.borrow_and_update().clone();
            changed.borrow_and_update();
            let next = self.look(&sessions, &chat_rows).await;
            let parents = self.tasks.parents();
            for parent in known.union(&parents) {
                self.sessions.refresh_delegated(parent);
            }
            known = parents;
            let beat_in = self
                .sessions
                .heartbeat_and_next_in(known.iter().map(String::as_str));
            let wake_in = match (next, beat_in) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let tick = async {
                match wake_in {
                    None => std::future::pending().await,
                    Some(delay) => tokio::time::sleep(delay).await,
                }
            };
            tokio::select! {
                changed = rows.changed() => if changed.is_err() { return },
                changed = chats.changed() => if changed.is_err() { return },
                changed = changed.changed() => if changed.is_err() { return },
                _ = wake.recv(), if !known.is_empty() => {}
                () = tick => {}
            }
        }
    }

    async fn redeliver(&self) {
        for task in self.tasks.held() {
            let Some(message) = task
                .delivery_message_id
                .clone()
                .filter(|_| task.delivery_state == DeliveryState::Delivered)
            else {
                continue;
            };
            let there = self
                .doc_host
                .open_async(&task.parent_chat_id)
                .await
                .ok()
                .and_then(|handle| handle.doc().read_entries_shared().ok())
                .is_some_and(|entries| entries.iter().any(|e| e.id == message));
            self.tasks.update_task(&task.task_id, |task| {
                task.delivery_state = if there {
                    DeliveryState::Acknowledged
                } else {
                    DeliveryState::Pending
                };
            });
        }
    }

    async fn look(&self, sessions: &[Session], chats: &[Chat]) -> Option<Duration> {
        let now = Utc::now();
        let mut next: Option<Duration> = None;
        for parent in self.tasks.parents() {
            let archived = chats.iter().find(|c| c.id == parent).is_some_and(|c| c.archived);
            if archived || self.workspace.chat_deleted(&parent) {
                self.stop(&parent, None);
            }
        }
        for task in self.tasks.held().into_iter().filter(DelegatedTask::is_open) {
            let child = chats.iter().find(|c| c.id == task.child_chat_id);
            let gone = match child {
                Some(child) if child.archived => Some("The person archived this chat."),
                None if self.workspace.chat_deleted(&task.child_chat_id) => Some("This chat was deleted."),
                _ => None,
            };
            if let Some(why) = gone {
                self.settle(&task.task_id, DelegatedStatus::Cancelled, Some(why.to_owned()));
                continue;
            }
            let device = child
                .map(|c| c.device_id.clone())
                .filter(|device| *device != task.target_device_id);
            if let Some(device) = device {
                self.tasks.update_task(&task.task_id, |task| task.target_device_id = device);
                continue;
            }
            if task.awaiting_slot {
                continue;
            }
            let Some(status) = evidence(&task, row_of(sessions, &task), now) else {
                continue;
            };
            if status.is_settled() {
                self.finalize(task, status);
                continue;
            }
            lock(&self.tasks.inner.last_live).insert(task.task_id.clone(), now);
            if status != task.status || (!task.saw_active && status == DelegatedStatus::Running) {
                self.tasks.update_task(&task.task_id, |task| {
                    task.status = status;
                    task.saw_active = true;
                    if status != DelegatedStatus::AwaitingInput {
                        task.input = None;
                    }
                });
                if status != DelegatedStatus::AwaitingInput {
                    lock(&self.tasks.inner.asked).remove(&task.task_id);
                }
            }
            if status == DelegatedStatus::AwaitingInput && !self.note_question(&task) {
                next = Some(QUESTION_RETRY);
            }
        }
        let open_ids: HashSet<String> = self
            .tasks
            .held()
            .into_iter()
            .filter(DelegatedTask::is_open)
            .map(|t| t.task_id)
            .collect();
        lock(&self.tasks.inner.last_live).retain(|id, _| open_ids.contains(id));
        lock(&self.tasks.inner.stalled).retain(|id, _| open_ids.contains(id));
        // Navigator anomaly watchdog: detect stalled running workers without polling tokens.
        if let Some(nav_store) = self.navigator.as_ref() {
            let stall_secs = nav_store.settings().stall_timeout_secs as i64;
            let mut stalled_by_parent: HashMap<String, Vec<DelegatedTask>> = HashMap::new();
            for task in self.tasks.held().into_iter().filter(DelegatedTask::is_open) {
                if task.status != DelegatedStatus::Running {
                    continue;
                }
                let is_nav = chats
                    .iter()
                    .find(|c| c.id == task.parent_chat_id)
                    .is_some_and(Chat::is_navigator);
                if !is_nav {
                    continue;
                }
                let row = row_of(sessions, &task);
                // Do not flag workers legitimately waiting on background tests/builds or user input.
                if row.is_some_and(|r| !r.background_tasks.is_empty() || r.waiting.is_some()) {
                    continue;
                }
                let last_touch = self
                    .sessions
                    .last_activity_at(&task.child_chat_id)
                    .or_else(|| row.map(|r| r.updated_at))
                    .or_else(|| lock(&self.tasks.inner.last_live).get(&task.task_id).copied())
                    .unwrap_or(task.updated_at);
                let idle_for = (now - last_touch).num_seconds();
                if idle_for >= stall_secs {
                    let recently_notified = lock(&self.tasks.inner.stalled)
                        .get(&task.task_id)
                        .is_some_and(|at| (now - *at).num_seconds() < stall_secs);
                    if !recently_notified {
                        stalled_by_parent
                            .entry(task.parent_chat_id.clone())
                            .or_default()
                            .push(task);
                    }
                }
            }
            for (parent, stalled_tasks) in stalled_by_parent {
                if !self.sessions.turn_in_flight(&parent)
                    && !lock(&self.tasks.inner.waking).contains(&parent)
                {
                    {
                        let mut stalled = lock(&self.tasks.inner.stalled);
                        for task in &stalled_tasks {
                            stalled.insert(task.task_id.clone(), now);
                        }
                    }
                    let held = self.tasks.held_for(&parent);
                    self.deliver(&parent, WakeKind::Anomaly, stalled_tasks, held);
                }
            }
        }
        self.promote_queued_slots(sessions, chats).await;
        for parent in self.tasks.parents() {
            if let Some(due) = self.wake(&parent) {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        next
    }

    async fn promote_queued_slots(&self, sessions: &[Session], chats: &[Chat]) {
        let Some(nav_store) = self.navigator.as_ref() else {
            return;
        };
        let attached = self.tasks.awaiting_slot_commands_snapshot();
        if attached.is_empty() {
            return;
        }
        let mut root_ids: Vec<String> = Vec::new();
        for task in self.tasks.held() {
            if !task.is_open() || !task.awaiting_slot || !attached.contains_key(&task.task_id) {
                continue;
            }
            if let Some(root) = crate::navigator::root_navigator_chat(chats, &task.parent_chat_id)
                && !root_ids.contains(&root.id)
            {
                root_ids.push(root.id.clone());
            }
        }
        if root_ids.is_empty() {
            return;
        }

        for root_nav_id in root_ids {
            let reg_lock = nav_store.registration_lock(&root_nav_id);
            let to_launch: Vec<(String, String, QueuedSlotCommand)> = {
                let _reg_guard = lock(&reg_lock);
                let Some(root_nav) = chats.iter().find(|c| c.id == root_nav_id && !c.archived) else {
                    continue;
                };
                let eff = nav_store.effective(root_nav.navigator.as_deref());
                let root_board = self.doc_host.mission_board(&root_nav_id).ok().flatten();
                if root_board.as_ref().is_some_and(|b| {
                    matches!(b.status, MissionStatus::PausedGuardrail | MissionStatus::Stopped)
                }) {
                    continue;
                }

                let mut paused_or_stopped_owners: HashSet<String> = HashSet::new();
                let mut tree_tasks: Vec<MissionTask> = root_board
                    .as_ref()
                    .map(|b| b.tasks.clone())
                    .unwrap_or_default();
                for nav_id in crate::navigator::navigator_tree_chat_ids(chats, &root_nav_id) {
                    if nav_id == root_nav_id {
                        continue;
                    }
                    if let Ok(Some(board)) = self.doc_host.mission_board(nav_id) {
                        if matches!(
                            board.status,
                            MissionStatus::PausedGuardrail | MissionStatus::Stopped
                        ) {
                            paused_or_stopped_owners.insert(nav_id.to_owned());
                        }
                        tree_tasks.extend(board.tasks);
                    }
                }

                let attached_now = self.tasks.awaiting_slot_commands_snapshot();
                let held = self.tasks.held();
                let mut dispatched: Vec<DelegatedTask> = Vec::new();
                let mut candidates: Vec<DelegatedTask> = Vec::new();
                for task in held {
                    if !task.is_open() {
                        continue;
                    }
                    if !crate::navigator::root_navigator_chat(chats, &task.parent_chat_id)
                        .is_some_and(|r| r.id == root_nav_id)
                    {
                        continue;
                    }
                    if task.awaiting_slot {
                        if attached_now.contains_key(&task.task_id) {
                            candidates.push(task);
                        }
                    } else {
                        dispatched.push(task);
                    }
                }
                if candidates.is_empty() {
                    continue;
                }
                candidates.sort_by(|a, b| {
                    a.created_at
                        .cmp(&b.created_at)
                        .then_with(|| a.task_id.cmp(&b.task_id))
                });

                let resolve_role = |child_id: &str| -> Option<String> {
                    for task in &tree_tasks {
                        if task.reviewer_chat_id.as_deref() == Some(child_id) {
                            return Some("reviewer".to_owned());
                        }
                        if task.worker_chat_id.as_deref() == Some(child_id) {
                            return Some(task.effective_role_name().to_owned());
                        }
                    }
                    let cfg = chats
                        .iter()
                        .find(|c| c.id == child_id)
                        .and_then(|c| c.config.as_ref());
                    if cfg.map(|c| c.sandbox) == Some(SandboxLevel::ReadOnly) {
                        None
                    } else {
                        Some("implementer".to_owned())
                    }
                };

                let mut dispatched_count = dispatched.len() as u32;
                let mut role_counts: HashMap<String, usize> = HashMap::new();
                for task in &dispatched {
                    if let Some(role) = resolve_role(&task.child_chat_id) {
                        *role_counts.entry(role.to_ascii_lowercase()).or_default() += 1;
                    }
                }

                let mut promoted = Vec::new();
                for task in candidates {
                    if dispatched_count >= eff.max_concurrent_workers {
                        break;
                    }
                    let owner_paused = paused_or_stopped_owners.contains(&task.parent_chat_id)
                        || attached_now
                            .get(&task.task_id)
                            .and_then(|o| o.as_deref())
                            .is_some_and(|o| paused_or_stopped_owners.contains(o));
                    if owner_paused {
                        continue;
                    }
                    let cand_role = resolve_role(&task.child_chat_id);
                    if let Some(ref role_name) = cand_role
                        && let Some(spec) = eff.crew_preset.role_spec(role_name)
                        && let Some(cap) = spec.max_threads
                    {
                        let active = role_counts
                            .get(&role_name.to_ascii_lowercase())
                            .copied()
                            .unwrap_or(0);
                        if active >= cap as usize {
                            continue;
                        }
                    }
                    let fresh_baseline = chats
                        .iter()
                        .find(|c| c.id == task.child_chat_id)
                        .map(|c| baseline_of(sessions, c));
                    if let Some(cmd) = self
                        .tasks
                        .promote_slot_task_with_baseline(&task.task_id, fresh_baseline)
                    {
                        dispatched_count = dispatched_count.saturating_add(1);
                        if let Some(role_name) = cand_role {
                            *role_counts
                                .entry(role_name.to_ascii_lowercase())
                                .or_default() += 1;
                        }
                        promoted.push((task.task_id, task.parent_chat_id, cmd));
                    }
                }
                promoted
            };

            for (task_id, parent_chat_id, cmd) in to_launch {
                let origin = match (cmd.origin_user_id.clone(), cmd.origin_share_chat_id.clone()) {
                    (Some(user_id), Some(share_chat_id)) => {
                        Some(crate::doc_host::DelegatedOrigin {
                            user_id,
                            share_chat_id,
                        })
                    }
                    (Some(user_id), None) => {
                        let share_chat_id = self
                            .doc_host
                            .shared_non_owner_origin_for_chat(&parent_chat_id)
                            .map(|(_, o)| o.share_chat_id)
                            .unwrap_or_else(|| parent_chat_id.clone());
                        Some(crate::doc_host::DelegatedOrigin {
                            user_id,
                            share_chat_id,
                        })
                    }
                    (None, _) => self
                        .doc_host
                        .shared_non_owner_origin_for_chat(&parent_chat_id)
                        .map(|(_, o)| o),
                };
                if let Some(reason) = self
                    .doc_host
                    .provider_delegation_rejection_for_command(
                        &cmd.child_chat_id,
                        &cmd.payload,
                        origin.as_ref(),
                    )
                    .await
                {
                    nav_store.release_pending_retry_by_delegation(&task_id);
                    self.settle(&task_id, DelegatedStatus::Failed, Some(reason));
                    continue;
                }
                match self
                    .doc_host
                    .queue_command_with_origin(&cmd.child_chat_id, cmd.payload, origin)
                {
                    Ok(_) => {
                        if let (Some(owner_id), Some(mission_task_id)) = (
                            cmd.mission_owner_id.as_deref(),
                            cmd.mission_task_id.as_deref(),
                        ) {
                            let board_updated = {
                                let _reg_guard = lock(&reg_lock);
                                let board_lock = nav_store.board_lock(owner_id);
                                let _board_guard = lock(&board_lock);
                                let mut updated = false;
                                if let Ok(Some(mut board)) = self.doc_host.mission_board(owner_id)
                                    && let Some(mission_task) = board.task_mut(mission_task_id)
                                {
                                    let now = Utc::now();
                                    let matched = if cmd.is_reviewer {
                                        if mission_task.reviewer_chat_id.as_deref()
                                            == Some(cmd.child_chat_id.as_str())
                                        {
                                            mission_task.status = MissionTaskStatus::Reviewing;
                                            true
                                        } else {
                                            false
                                        }
                                    } else if mission_task.worker_chat_id.as_deref()
                                        == Some(cmd.child_chat_id.as_str())
                                    {
                                        mission_task.attempts =
                                            mission_task.attempts.saturating_add(1);
                                        mission_task.status = MissionTaskStatus::Running;
                                        mission_task.worktree_hibernated = false;
                                        true
                                    } else {
                                        false
                                    };
                                    if matched {
                                        mission_task.updated_at = now;
                                        board.updated_at = crate::navigator::next_board_timestamp(
                                            Some(board.updated_at),
                                        );
                                        if let Err(error) =
                                            self.doc_host.set_mission_board(owner_id, &board)
                                        {
                                            tracing::warn!(
                                                owner = %owner_id,
                                                task = %mission_task_id,
                                                %error,
                                                "failed to update Mission Board on queued slot promotion"
                                            );
                                        } else {
                                            updated = true;
                                        }
                                    }
                                }
                                nav_store.release_pending_retry_by_delegation(&task_id);
                                updated
                            };
                            if board_updated {
                                nav_store.notify_mission_changed(owner_id);
                            }
                        } else {
                            nav_store.release_pending_retry_by_delegation(&task_id);
                        }
                    }
                    Err(error) => {
                        nav_store.release_pending_retry_by_delegation(&task_id);
                        self.settle(
                            &task_id,
                            DelegatedStatus::Failed,
                            Some(format!("Failed to launch queued worker: {error}")),
                        );
                    }
                }
            }
        }
    }

    fn stop(&self, parent: &str, current_turn: Option<&str>) {
        for task in self.tasks.stop_parent(parent, current_turn) {
            if let Some(nav_store) = self.navigator.as_ref() {
                nav_store.release_pending_retry_by_delegation(&task.task_id);
            }
            if !task.awaiting_slot {
                interrupt(&self.doc_host, &task.child_chat_id);
            }
        }
    }

    fn settle(&self, task_id: &str, status: DelegatedStatus, result: Option<String>) {
        lock(&self.tasks.inner.asked).remove(task_id);
        self.tasks.update(|state| {
            state.queued_commands.remove(task_id);
            let Some(task) = state.tasks.iter_mut().find(|t| t.task_id == task_id) else {
                return;
            };
            if task.status.is_settled() {
                return;
            }
            task.status = status;
            task.awaiting_slot = false;
            task.settled_at = Some(Utc::now());
            task.result = result;
            task.input = None;
            task.updated_at = Utc::now();
        });
    }

    fn finalize(&self, task: DelegatedTask, status: DelegatedStatus) {
        if !lock(&self.tasks.inner.finalizing).insert(task.task_id.clone()) {
            return;
        }
        let this = self.clone();
        self.doc_host.spawn_worker(async move {
            let local = task.target_device_id == this.doc_host.device_id();
            let timing = this.tasks.timing();
            let limit = if local { timing.reply_local } else { timing.reply_remote };
            let deadline = tokio::time::Instant::now() + limit;
            let mut pause = Duration::from_millis(50);
            let reply = loop {
                let read = read_reply(&this.doc_host, &task);
                match read {
                    Reply::Said(text) => break Some(text),
                    Reply::Nothing if status != DelegatedStatus::Completed => break None,
                    _ if tokio::time::Instant::now() + pause >= deadline => {
                        if matches!(read, Reply::NotSent) && local {
                            this.rebase(&task);
                            lock(&this.tasks.inner.finalizing).remove(&task.task_id);
                            return;
                        }
                        break None;
                    }
                    _ => {}
                }
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(15));
            };
            this.settle(&task.task_id, status, reply);
            lock(&this.tasks.inner.finalizing).remove(&task.task_id);
        });
    }

    fn rebase(&self, task: &DelegatedTask) {
        let sessions = self.workspace.merged_sessions(&self.sessions.watch_sessions());
        let baseline = row_of(&sessions, task).map(|s| DelegationBaseline {
            last_completed_turn: s.last_completed_turn.clone(),
            last_outcome_at: s.last_turn_outcome.map(|o| o.finished_at),
        });
        if let Some(baseline) = baseline {
            self.tasks.update_task(&task.task_id, |task| {
                task.baseline = baseline;
                task.saw_active = false;
            });
        }
    }

    fn note_question(&self, task: &DelegatedTask) -> bool {
        let Some((request_id, questions)) = open_question(&self.doc_host, &task.child_chat_id) else {
            return false;
        };
        if cielon_proto::is_approval(&questions) {
            return true;
        }
        if task.input.as_ref().is_some_and(|input| input.request_id == request_id) {
            return true;
        }
        lock(&self.tasks.inner.asked).insert(task.task_id.clone(), tokio::time::Instant::now());
        self.tasks.update_task(&task.task_id, |task| {
            task.input = Some(DelegatedInput {
                request_id,
                message_id: None,
            });
        });
        true
    }

    fn wake(&self, parent: &str) -> Option<Duration> {
        if self.sessions.turn_in_flight(parent) || lock(&self.tasks.inner.waking).contains(parent) {
            return None;
        }
        let now = tokio::time::Instant::now();
        if let Some((_, at)) = lock(&self.tasks.inner.backoff).get(parent)
            && *at > now
        {
            return Some(*at - now);
        }
        let timing = self.tasks.timing();
        let held: Vec<DelegatedTask> = self
            .tasks
            .held()
            .into_iter()
            .filter(|t| t.parent_chat_id == parent)
            .collect();
        let open_turns: HashSet<&str> = held
            .iter()
            .filter(|t| t.is_open())
            .map(|t| t.parent_turn_id.as_str())
            .collect();
        let results: Vec<DelegatedTask> = held
            .iter()
            .filter(|t| t.status.is_settled() && t.delivery_state == DeliveryState::Pending)
            .filter(|t| {
                t.completion_wake == CompletionWake::Always || !open_turns.contains(t.parent_turn_id.as_str())
            })
            .cloned()
            .collect();
        if !results.is_empty() {
            let latest = results.iter().map(|t| t.settled_at.unwrap_or(t.updated_at)).max();
            let since = latest.map_or(timing.coalesce, |at| (Utc::now() - at).to_std().unwrap_or_default());
            if since < timing.coalesce {
                return Some(timing.coalesce - since);
            }
            self.deliver(parent, WakeKind::Results, results, held);
            return None;
        }
        let mut due: Option<Duration> = None;
        let asked = lock(&self.tasks.inner.asked).clone();
        let questions: Vec<DelegatedTask> = held
            .iter()
            .filter(|t| t.is_open() && t.input.as_ref().is_some_and(|i| i.message_id.is_none()))
            .filter(|t| match asked.get(&t.task_id) {
                Some(at) if at.elapsed() < timing.question_grace => {
                    let left = timing.question_grace - at.elapsed();
                    due = Some(due.map_or(left, |d| d.min(left)));
                    false
                }
                _ => true,
            })
            .cloned()
            .collect();
        if !questions.is_empty() {
            self.deliver(parent, WakeKind::Question, questions, held);
            return None;
        }
        due
    }

    fn deliver(&self, parent: &str, kind: WakeKind, tasks: Vec<DelegatedTask>, held: Vec<DelegatedTask>) {
        lock(&self.tasks.inner.waking).insert(parent.to_owned());
        let message_id = format!("delegated-{}", uuid::Uuid::new_v4());
        let told: HashSet<&str> = tasks.iter().map(|t| t.task_id.as_str()).collect();
        let open: Vec<&DelegatedTask> = held
            .iter()
            .filter(|t| t.is_open() && (kind == WakeKind::Question || !told.contains(t.task_id.as_str())))
            .collect();
        let notice = WakeNotice {
            kind,
            tasks: tasks.iter().map(wake_item).collect(),
            open: open.len(),
        };
        let mut body = match kind {
            WakeKind::Results => results_body(&tasks, &open),
            WakeKind::Question => questions_body(&self.doc_host, &tasks),
            WakeKind::Anomaly => anomaly_body(&tasks),
        };
        if let Ok(Some(parent_chat)) = self.workspace.chat(parent)
            && parent_chat.is_navigator()
            && let Ok(Some(board)) = self.doc_host.mission_board(parent)
        {
            body = format!("{}\n\n{body}", board.compact_digest());
        }
        let text = delegation::wake_message(&notice, &body);
        for task in &tasks {
            self.tasks.update_task(&task.task_id, |task| match kind {
                WakeKind::Results => {
                    task.delivery_state = DeliveryState::Delivered;
                    task.delivery_message_id = Some(message_id.clone());
                }
                WakeKind::Question => {
                    if let Some(input) = task.input.as_mut() {
                        input.message_id = Some(message_id.clone());
                    }
                }
                WakeKind::Anomaly => {}
            });
        }
        let this = self.clone();
        let parent = parent.to_owned();
        self.doc_host.spawn_worker(async move {
            let sent = this.doc_host.deliver_wake(&parent, &message_id, &text).await;
            let sent = match sent {
                Ok(true) => true,
                Ok(false) => {
                    let mut backoff = lock(&this.tasks.inner.backoff);
                    let tries = backoff.get(&parent).map_or(0, |(tries, _)| *tries);
                    let next = tokio::time::Instant::now() + this.tasks.timing().tick;
                    backoff.insert(parent.clone(), (tries, next));
                    false
                }
                Err(error) => {
                    tracing::warn!(chat = %parent, %error, "delegated results weren't delivered");
                    let mut backoff = lock(&this.tasks.inner.backoff);
                    let tries = backoff.get(&parent).map_or(1, |(tries, _)| tries + 1);
                    let wait = Duration::from_secs(2u64 << tries.min(7));
                    backoff.insert(parent.clone(), (tries, tokio::time::Instant::now() + wait));
                    tries >= MAX_WAKE_TRIES
                }
            };
            if sent {
                lock(&this.tasks.inner.backoff).remove(&parent);
            }
            for task in &tasks {
                this.tasks.update_task(&task.task_id, |task| match kind {
                    WakeKind::Results if task.delivery_state != DeliveryState::Delivered => {}
                    WakeKind::Results if sent => task.delivery_state = DeliveryState::Acknowledged,
                    WakeKind::Results => {
                        task.delivery_state = DeliveryState::Pending;
                        task.delivery_message_id = None;
                    }
                    WakeKind::Question => {
                        if !sent && let Some(input) = task.input.as_mut() {
                            input.message_id = None;
                        }
                    }
                    WakeKind::Anomaly => {}
                });
            }
            lock(&this.tasks.inner.waking).remove(&parent);
            this.tasks.inner.changed.send_modify(|n| *n += 1);
        });
    }
}

pub(crate) fn interrupt(doc_host: &DocHost, child: &str) {
    if let Err(error) = doc_host.queue_command(child, SessionCommandPayload::Interrupt {}) {
        tracing::warn!(chat = %child, %error, "a delegated chat couldn't be stopped");
    }
}

fn wake_item(task: &DelegatedTask) -> WakeItem {
    WakeItem {
        task_id: task.task_id.clone(),
        chat_id: task.child_chat_id.clone(),
        device_id: task.target_device_id.clone(),
        title: task.title.clone(),
        harness: task.harness,
        status: task.status,
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn results_body(tasks: &[DelegatedTask], open: &[&DelegatedTask]) -> String {
    let mut body = format!(
        "{} you delegated settled. This is Cielon, not the person: nobody wrote this message. \
         Each result below is the child chat's own final reply, quoted.\n",
        plural(tasks.len(), "task", "tasks")
    );
    for task in tasks {
        let status = match task.status {
            DelegatedStatus::Failed => "failed",
            DelegatedStatus::Cancelled => "stopped before it finished",
            _ => "completed",
        };
        body.push_str(&format!(
            "\n<result task=\"{}\" chat=\"{}\" status=\"{status}\" title=\"{}\">\n",
            task.task_id,
            task.child_chat_id,
            delegation::quoted_result(&task.title).replace('"', "'"),
        ));
        match task.result.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            Some(result) => {
                body.push_str(&delegation::quoted_result(&clip(result)));
                if task.status == DelegatedStatus::Failed
                    && let Some((kind, advice)) = crate::navigator::classify_failure_anomaly(result)
                {
                    body.push_str(&format!("\n<anomaly kind=\"{kind:?}\">{advice}</anomaly>"));
                }
            }
            None => body.push_str("(No reply could be read. Use read_chat on that chat.)"),
        }
        body.push_str("\n</result>\n");
    }
    if open.is_empty() {
        body.push_str("\nNothing you delegated is still running. Carry on, and finish with your reply to the person.");
    } else {
        body.push_str(&format!(
            "\nStill running: {}. Carry on with what you have, or end your turn: you're woken when they settle.",
            open.iter()
                .map(|t| format!("{} ({})", delegation::quoted_result(&t.title), t.task_id))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    body
}

fn questions_body(doc_host: &DocHost, tasks: &[DelegatedTask]) -> String {
    let mut body = "A chat you delegated to asks something before it can go on. This is Cielon, not the person. \
                    Answer with respond_to_input if you can from what you know; if only the person can, ask them \
                    in your reply and end your turn (they may answer it in that chat themselves).\n"
        .to_owned();
    for task in tasks {
        let Some((request_id, questions)) = open_question(doc_host, &task.child_chat_id) else {
            continue;
        };
        body.push_str(&format!(
            "\n<result task=\"{}\" chat=\"{}\" request=\"{request_id}\" title=\"{}\">\n",
            task.task_id,
            task.child_chat_id,
            delegation::quoted_result(&task.title).replace('"', "'"),
        ));
        for q in questions {
            body.push_str(&format!("- [{}] {}", q.id, delegation::quoted_result(&q.question)));
            if !q.options.is_empty() {
                body.push_str(&format!(
                    " (options: {})",
                    delegation::quoted_result(&q.options.join(" | "))
                ));
            }
            body.push('\n');
        }
        body.push_str("</result>\n");
    }
    body
}

fn anomaly_body(tasks: &[DelegatedTask]) -> String {
    let mut body = "Navigator watchdog detected stalled worker progress. This is Cielon, not the person. \
                    Inspect the worker transcript with read_chat, steer it with send_message, or cancel_task \
                    and fail over to another harness in your Fleet (reusing the same worktree).\n"
        .to_owned();
    for task in tasks {
        body.push_str(&format!(
            "\n<anomaly kind=\"Stall\" task=\"{}\" chat=\"{}\" harness=\"{}\" title=\"{}\">\n\
             No recent progress detected while worker status is running.\n</anomaly>\n",
            task.task_id,
            task.child_chat_id,
            task.harness.as_str(),
            delegation::quoted_result(&task.title).replace('"', "'"),
        ));
    }
    body
}

fn clip(text: &str) -> String {
    if text.chars().count() <= RESULT_LIMIT {
        return text.to_owned();
    }
    let head: String = text.chars().take(RESULT_LIMIT).collect();
    format!("{head}\n… (cut short: read_chat has the rest)")
}

enum Reply {
    NotSent,
    Writing,
    Nothing,
    Said(String),
}

fn read_reply(doc_host: &DocHost, task: &DelegatedTask) -> Reply {
    let Some(entries) = doc_host
        .open(&task.child_chat_id)
        .ok()
        .and_then(|handle| handle.doc().read_entries_shared().ok())
    else {
        return Reply::NotSent;
    };
    let Some(at) = entries.iter().position(|e| e.id == task.message_id) else {
        return Reply::NotSent;
    };
    let mut said = None;
    let mut wrote = false;
    for entry in entries[at + 1..].iter().filter(|e| e.role == MessageRole::Assistant) {
        if entry.status == Some(MessageStatus::Streaming) {
            return Reply::Writing;
        }
        wrote = true;
        let mut text: Vec<&str> = Vec::new();
        for part in &entry.parts {
            match part {
                MessagePart::Text { text: t, .. } => text.push(t),
                MessagePart::Error { message, .. } => text.push(message),
                MessagePart::Tool { .. } => text.clear(),
                _ => {}
            }
        }
        let text = text.join("\n\n").trim().to_owned();
        if !text.is_empty() {
            said = Some(text);
        }
    }
    match said {
        Some(text) => Reply::Said(text),
        None if wrote => Reply::Nothing,
        None => Reply::Writing,
    }
}

fn open_question(doc_host: &DocHost, chat: &str) -> Option<(String, Vec<cielon_proto::UserInputQuestion>)> {
    let entries = doc_host.open(chat).ok()?.doc().read_entries_shared().ok()?;
    entries.iter().rev().flat_map(|e| e.parts.iter().rev()).find_map(|part| match part {
        MessagePart::Input {
            request_id,
            questions,
            resolved: false,
            ..
        } => Some((request_id.clone(), questions.clone())),
        _ => None,
    })
}

pub(crate) fn current_turn(doc_host: &DocHost, chat: &str) -> String {
    doc_host
        .open(chat)
        .ok()
        .and_then(|handle| handle.doc().read_entries_shared().ok())
        .and_then(|entries| {
            entries
                .iter()
                .rev()
                .find(|e| e.role == MessageRole::User)
                .map(|e| e.id.clone())
        })
        .unwrap_or_else(|| "start".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Delegations) {
        let dir = tempfile::tempdir().unwrap();
        let store = Delegations::open(dir.path());
        (dir, store)
    }

    fn new_task(child: &str, turn: &str) -> NewTask {
        NewTask {
            parent_chat_id: "parent".into(),
            parent_turn_id: turn.into(),
            child_chat_id: child.into(),
            target_device_id: "mac".into(),
            message_id: format!("m-{child}"),
            harness: HarnessId::Codex,
            model: None,
            title: child.into(),
            mode: DelegationMode::Async,
            completion_wake: CompletionWake::Always,
            baseline: DelegationBaseline::default(),
        }
    }

    fn row(status: SessionStatus) -> Session {
        Session {
            last_turn_outcome: None,
            terminal_activity: None,
            last_completed_turn: None,
            chat_id: "a".into(),
            device_id: "mac".into(),
            status,
            started_at: None,
            updated_at: Utc::now(),
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting: None,
            blocked_on_wait: false,
        }
    }

    #[test]
    fn tasks_survive_a_restart_and_a_dead_wait_is_pushed() {
        let (dir, store) = store();
        let mut new = new_task("a", "t1");
        new.mode = DelegationMode::Wait;
        let task = store.register(new).unwrap();
        let reopened = Delegations::open(dir.path());
        let kept = reopened.of_parent("parent");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].task_id, task.task_id);
        assert_eq!(kept[0].mode, DelegationMode::Async);
        assert_eq!(reopened.waiting_on("parent").unwrap()[0].child_chat_id.as_deref(), Some("a"));
        assert!(reopened.waiting_on("other").is_none());
    }

    #[test]
    fn a_follow_up_supersedes_the_childs_open_task() {
        let (_dir, store) = store();
        let first = store.register(new_task("a", "t1")).unwrap();
        let second = store.register(new_task("a", "t2")).unwrap();
        let tasks = store.of_parent("parent");
        assert_eq!(tasks[0].task_id, first.task_id);
        assert_eq!(tasks[0].delivery_state, DeliveryState::Disposed);
        assert!(tasks[1].is_open() && tasks[1].task_id == second.task_id);
        assert_eq!(store.waiting_on("parent").unwrap().len(), 1);
    }

    #[test]
    fn a_stop_disposes_what_ran_and_whatever_that_turn_starts_next() {
        let (_dir, store) = store();
        store.register(new_task("a", "t1")).unwrap();
        let done = store.register(new_task("b", "t1")).unwrap();
        store.update_task(&done.task_id, |t| t.status = DelegatedStatus::Completed);
        let stopped = store.stop_parent("parent", Some("t1"));
        assert_eq!(stopped.len(), 1, "only what still ran is stopped");
        assert_eq!(stopped[0].child_chat_id, "a");
        assert!(store.waiting_on("parent").is_none(), "the finished one's result is disposed too");
        assert!(store.register(new_task("c", "t1")).is_err());
        store.register(new_task("c", "t2")).expect("the person's next turn starts work again");
        assert_eq!(store.views("parent", &[])[0].cohort, CohortDisposition::Stopped);
        assert_eq!(store.views("parent", &[])[2].cohort, CohortDisposition::Open);
    }

    #[test]
    fn only_the_parent_acts_on_its_tasks() {
        let (_dir, store) = store();
        let task = store.register(new_task("a", "t1")).unwrap();
        assert!(store.cancel("someone", &task.task_id).is_none());
        assert!(!store.acknowledge("someone", &task.task_id, None));
        assert!(!store.make_async("someone", &task.task_id));
        assert!(!store.discard("someone", &task.task_id));
        assert!(store.waiting_on("parent").is_some());
        assert!(store.cancel("parent", &task.task_id).is_some());
        assert!(store.waiting_on("parent").is_none());
    }

    #[test]
    fn a_quiet_device_is_never_a_failure() {
        let (_dir, store) = store();
        let mut task = store.register(new_task("a", "t1")).unwrap();
        task.saw_active = true;
        let now = Utc::now();
        assert_eq!(evidence(&task, None, now), None);
        let mut quiet = row(SessionStatus::Working);
        quiet.updated_at = now - chrono::Duration::hours(5);
        assert_eq!(evidence(&task, Some(&quiet), now), None);
        quiet.updated_at = now;
        assert_eq!(evidence(&task, Some(&quiet), now), Some(DelegatedStatus::Running));
    }

    #[test]
    fn a_task_settles_on_an_end_after_it_was_sent() {
        let (_dir, store) = store();
        let mut task = store.register(new_task("a", "t1")).unwrap();
        let now = Utc::now();
        task.baseline.last_completed_turn = Some("before".into());
        let mut idle = row(SessionStatus::Idle);
        idle.last_completed_turn = Some("before".into());
        assert_eq!(evidence(&task, Some(&idle), now), None, "the turn before isn't this one");
        idle.last_completed_turn = Some("after".into());
        assert_eq!(evidence(&task, Some(&idle), now), Some(DelegatedStatus::Completed));
        idle.last_completed_turn = Some("before".into());
        idle.waiting = Some(cielon_proto::SessionWaiting { since: now, on: vec![] });
        assert_eq!(evidence(&task, Some(&idle), now), Some(DelegatedStatus::Running));
        idle.waiting = None;
        idle.last_turn_outcome = Some(cielon_proto::NativeTurnOutcome {
            status: DoneStatus::Interrupted,
            finished_at: now,
            resumes: false,
        });
        assert_eq!(evidence(&task, Some(&idle), now), Some(DelegatedStatus::Cancelled));
        idle.last_turn_outcome.as_mut().unwrap().resumes = true;
        assert_eq!(evidence(&task, Some(&idle), now), None);
        idle.last_turn_outcome.as_mut().unwrap().resumes = false;
        task.baseline.last_outcome_at = Some(now);
        assert_eq!(evidence(&task, Some(&idle), now), None);
        let mut errored = row(SessionStatus::Errored);
        errored.last_turn_outcome = Some(cielon_proto::NativeTurnOutcome {
            status: DoneStatus::Errored,
            finished_at: now + chrono::Duration::seconds(1),
            resumes: false,
        });
        assert_eq!(evidence(&task, Some(&errored), now), Some(DelegatedStatus::Failed));
    }

    #[test]
    fn what_was_told_is_forgotten_in_time_and_what_holds_never() {
        let (_dir, store) = store();
        let told = store.register(new_task("a", "t1")).unwrap();
        store.register(new_task("b", "t1")).unwrap();
        store.update(|state| {
            for task in &mut state.tasks {
                task.updated_at = Utc::now() - chrono::Duration::days(30);
            }
            let task = state.tasks.iter_mut().find(|t| t.task_id == told.task_id).unwrap();
            task.delivery_state = DeliveryState::Acknowledged;
        });
        let kept = store.of_parent("parent");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].child_chat_id, "b");
    }

    #[test]
    fn parents_expecting_follows_live_child_evidence_past_thirty_minutes() {
        let (_dir, store) = store();
        let task = store.register(new_task("a", "t1")).unwrap();
        let now = Utc::now();
        store.update(|state| {
            state.tasks[0].updated_at = now - HOLDS_MACHINE - chrono::Duration::minutes(5);
        });
        assert_eq!(store.parents_expecting(now), 0);

        lock(&store.inner.last_live).insert(task.task_id.clone(), now - chrono::Duration::seconds(10));
        assert_eq!(store.parents_expecting(now), 1);

        lock(&store.inner.last_live).insert(
            task.task_id,
            now - HOLDS_MACHINE - chrono::Duration::seconds(1),
        );
        assert_eq!(store.parents_expecting(now), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn supervisor_heartbeats_waiting_parent_even_under_constant_session_churn() {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::EngineCore::assemble(
            dir.path(),
            Arc::new(crate::HarnessRegistry::new()),
            HarnessId::Mock,
            None,
        )
        .unwrap();
        core.workspace
            .create_chat("parent", None, Some(&core.device_id), None, None)
            .unwrap();
        core.workspace
            .create_chat_with_parent("child", None, Some(&core.device_id), None, None, Some("parent".into()))
            .unwrap();
        core.workspace
            .create_chat("noisy", None, Some(&core.device_id), None, None)
            .unwrap();

        core.sessions
            .delegations()
            .register(NewTask {
                parent_chat_id: "parent".into(),
                parent_turn_id: "t1".into(),
                child_chat_id: "child".into(),
                target_device_id: core.device_id.clone(),
                message_id: "m1".into(),
                harness: HarnessId::Mock,
                model: None,
                title: "Child work".into(),
                mode: DelegationMode::Async,
                completion_wake: CompletionWake::Always,
                baseline: DelegationBaseline::default(),
            })
            .unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            while !core
                .sessions
                .session_status("parent")
                .is_some_and(|s| s.waiting.is_some())
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("parent enters waiting");

        let old = Utc::now()
            - chrono::Duration::milliseconds(cielon_proto::view::SESSION_HEARTBEAT_MS + 5_000);
        core.sessions.set_updated_at_for_tests("parent", old);

        let churn_workspace = core.workspace.clone();
        let churn_device = core.device_id.clone();
        let churn = tokio::spawn(async move {
            for i in 0..20 {
                let mut noisy = row(if i % 2 == 0 {
                    SessionStatus::Working
                } else {
                    SessionStatus::Idle
                });
                noisy.chat_id = "noisy".into();
                noisy.device_id = churn_device.clone();
                noisy.updated_at = Utc::now();
                churn_workspace.record_session(&noisy);
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        });

        tokio::time::timeout(Duration::from_secs(2), async {
            while core
                .sessions
                .session_status("parent")
                .is_none_or(|s| s.updated_at <= old)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("parent heartbeat must not be starved by session churn");

        let parent = core.sessions.session_status("parent").unwrap();
        assert!(parent.waiting.is_some());
        assert!(
            cielon_proto::view::waiting(Some(&parent), Utc::now()).is_some(),
            "parent waiting row remains fresh"
        );
        churn.abort();
        core.shutdown().await;
    }

    #[test]
    fn queued_slot_commands_persist_promote_and_cleanup_on_cancel_discard_stop_and_supersede() {
        let (dir, store) = store();
        let make_cmd = |child: &str| QueuedSlotCommand {
            child_chat_id: child.into(),
            payload: SessionCommandPayload::Run {
                request: cielon_proto::RunRequest {
                    mcp: None,
                    prompt: format!("run {child}"),
                    harness: Some(HarnessId::Mock),
                    model: None,
                    reasoning: None,
                    model_options: Default::default(),
                    cwd: "/tmp".into(),
                    sandbox: SandboxLevel::WorkspaceWrite,
                    auto_approve: false,
                    access: cielon_proto::AccessMode::AutoAcceptEdits,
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
                message_id: format!("m-{child}"),
            },
            mission_owner_id: Some("parent".into()),
            mission_task_id: Some(format!("mt-{child}")),
            is_reviewer: false,
            origin_user_id: None,
            origin_share_chat_id: None,
        };

        let t1 = store.register_with_slot(new_task("a", "t1"), true).unwrap();
        let t2 = store.register_with_slot(new_task("b", "t1"), true).unwrap();
        let t3 = store.register_with_slot(new_task("c", "t1"), true).unwrap();
        let t4 = store.register_with_slot(new_task("d", "t1"), true).unwrap();
        let t5 = store.register_with_slot(new_task("e", "t1"), true).unwrap();

        assert!(store.attach_slot_command("parent", &t1.task_id, make_cmd("a")).unwrap());
        assert!(store.attach_slot_command("parent", &t2.task_id, make_cmd("b")).unwrap());
        assert!(store.attach_slot_command("parent", &t3.task_id, make_cmd("c")).unwrap());
        assert!(store.attach_slot_command("parent", &t4.task_id, make_cmd("d")).unwrap());
        assert!(store.attach_slot_command("parent", &t5.task_id, make_cmd("e")).unwrap());

        // Non-owner returns Ok(false); non-awaiting task returns Err.
        assert!(!store.attach_slot_command("other", &t1.task_id, make_cmd("a")).unwrap());
        let running = store.register(new_task("r", "t1")).unwrap();
        assert!(store.attach_slot_command("parent", &running.task_id, make_cmd("r")).is_err());

        // Reopen from disk: awaiting_slot and queued_commands survive restart.
        let reopened = Delegations::open(dir.path());
        assert_eq!(reopened.waiting_on("parent").unwrap().len(), 6);
        let promoted = reopened.promote_slot_task(&t1.task_id).expect("t1 promoted");
        assert_eq!(promoted.child_chat_id, "a");
        assert!(
            !reopened
                .of_parent("parent")
                .into_iter()
                .find(|t| t.task_id == t1.task_id)
                .unwrap()
                .awaiting_slot
        );
        // Second promote on same task returns None.
        assert!(reopened.promote_slot_task(&t1.task_id).is_none());

        // Cancel drops queued command.
        assert!(reopened.cancel("parent", &t2.task_id).is_some());
        assert!(reopened.take_slot_command(&t2.task_id).is_none());

        // Discard drops queued command.
        assert!(reopened.discard("parent", &t3.task_id));
        assert!(reopened.take_slot_command(&t3.task_id).is_none());

        // Supersede in register drops queued command for old task on same child.
        let _t4_new = reopened.register_with_slot(new_task("d", "t1"), false).unwrap();
        assert!(reopened.take_slot_command(&t4.task_id).is_none());

        // stop_parent drops queued commands for remaining tasks.
        let stopped = reopened.stop_parent("parent", Some("t1"));
        assert!(stopped.iter().any(|t| t.task_id == t5.task_id && t.awaiting_slot));
        assert!(reopened.take_slot_command(&t5.task_id).is_none());
    }

    #[tokio::test]
    async fn stall_watchdog_uses_real_activity_not_heartbeat_and_defers_stalled_mark_while_parent_busy() {
        use cielon_harness::scripted::{Gate, ScriptedHarness, TurnScript};

        let dir = tempfile::tempdir().unwrap();
        let parent_gate = Gate::new();
        let worker_gate = Gate::new();
        let harness = Arc::new(
            ScriptedHarness::as_claude()
                .with_id(HarnessId::Mock)
                .push_turn(
                    TurnScript::new()
                        .emit(cielon_proto::AgentEvent::SessionStarted {
                            harness: HarnessId::Mock,
                            model: "mock".into(),
                            tools: Vec::new(),
                            cwd: dir.path().to_string_lossy().into_owned(),
                            session_id: "s-nav".into(),
                            assistant_message_id: "a-nav".into(),
                        })
                        .wait_for_gate(parent_gate.clone())
                        .emit_done(DoneStatus::Completed),
                )
                .push_turn(
                    TurnScript::new()
                        .emit(cielon_proto::AgentEvent::SessionStarted {
                            harness: HarnessId::Mock,
                            model: "mock".into(),
                            tools: Vec::new(),
                            cwd: dir.path().to_string_lossy().into_owned(),
                            session_id: "s-worker".into(),
                            assistant_message_id: "a-worker".into(),
                        })
                        .wait_for_gate(worker_gate.clone())
                        .emit_done(DoneStatus::Completed),
                ),
        );
        let registry = Arc::new(crate::HarnessRegistry::new());
        registry.register(harness);
        let core = crate::EngineCore::assemble(dir.path(), registry, HarnessId::Mock, None).unwrap();

        let mut nav_settings = core.navigator.settings();
        nav_settings.stall_timeout_secs = 30;
        core.navigator.set_settings(nav_settings).unwrap();

        core.workspace
            .create_chat_hosted_with_kind(
                "nav-stall",
                None,
                Some(&core.device_id),
                None,
                None,
                Some(dir.path().to_string_lossy().into_owned()),
                None,
                None,
                cielon_proto::ChatKind::Navigator,
                Some(cielon_proto::NavigatorConfig::default()),
            )
            .unwrap();
        core.workspace
            .create_chat_with_parent(
                "worker-stall",
                None,
                Some(&core.device_id),
                None,
                Some(dir.path().to_string_lossy().into_owned()),
                Some("nav-stall".into()),
            )
            .unwrap();

        let req = |prompt: &str| cielon_proto::RunRequest {
            mcp: None,
            prompt: prompt.into(),
            harness: Some(HarnessId::Mock),
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: dir.path().to_string_lossy().into_owned(),
            sandbox: SandboxLevel::WorkspaceWrite,
            auto_approve: true,
            access: cielon_proto::AccessMode::FullAccess,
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
        };

        // Start BOTH parent Navigator turn and worker turn so both are in-flight.
        core.sessions
            .dispatch("nav-stall", HarnessId::Mock, req("plan"), None)
            .await
            .unwrap();
        parent_gate.wait_entered().await;

        core.sessions
            .dispatch("worker-stall", HarnessId::Mock, req("work"), None)
            .await
            .unwrap();
        worker_gate.wait_entered().await;

        let task = core
            .sessions
            .delegations()
            .register(NewTask {
                parent_chat_id: "nav-stall".into(),
                parent_turn_id: "t1".into(),
                child_chat_id: "worker-stall".into(),
                target_device_id: core.device_id.clone(),
                message_id: "m-w1".into(),
                harness: HarnessId::Mock,
                model: None,
                title: "Wedged worker".into(),
                mode: DelegationMode::Async,
                completion_wake: CompletionWake::Always,
                baseline: DelegationBaseline::default(),
            })
            .unwrap();

        let sup = Supervisor {
            tasks: core.sessions.delegations().clone(),
            doc_host: core.doc_host.clone(),
            workspace: core.workspace.clone(),
            sessions: core.sessions.clone(),
            navigator: Some(core.navigator.clone()),
        };

        let chats = core.workspace.read_chats().unwrap();
        let mut sessions_snap = core.sessions.watch_sessions().borrow().clone();
        // Keep session row `updated_at` brand-new (simulating 25s live_heartbeat!),
        // while real stream activity `last_activity_at` is 90s old (> 30s stall_timeout_secs).
        for s in &mut sessions_snap {
            if s.chat_id == "worker-stall" {
                s.updated_at = Utc::now();
            }
        }
        core.sessions
            .set_last_activity_at_for_test("worker-stall", Utc::now() - chrono::Duration::seconds(90));

        // 1. First look() marks task Running AND sees stall while parent IS busy (`turn_in_flight`).
        //    It MUST NOT insert into `stalled` yet, so the alert isn't suppressed for a full window!
        sup.look(&sessions_snap, &chats).await;
        assert!(core.sessions.turn_in_flight("nav-stall"));
        assert!(
            !lock(&sup.tasks.inner.stalled).contains_key(&task.task_id),
            "Supervisor::look must not mark task stalled while parent turn is in flight"
        );

        // 2. Release parent Navigator turn so parent becomes idle.
        parent_gate.open();
        tokio::time::timeout(Duration::from_secs(3), async {
            while core.sessions.turn_in_flight("nav-stall") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("nav-stall finishes turn");

        // 3. Next look() sees `!turn_in_flight("nav-stall")`, marks `stalled`, and queues Anomaly wake!
        sup.look(&sessions_snap, &chats).await;
        assert!(
            lock(&sup.tasks.inner.stalled).contains_key(&task.task_id),
            "wedged local worker must trip stall_timeout_secs despite fresh live_heartbeat updated_at"
        );

        worker_gate.open();
        core.shutdown().await;
    }
}
