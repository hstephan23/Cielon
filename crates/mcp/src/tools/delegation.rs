use serde::Deserialize;
use serde_json::{Value, json};
use cielon_proto::{AccessMode, Chat, ChildKind, DelegatedStatus, DelegatedTask, DelegatedTaskView, DelegationMode};
use cielon_rpc::methods;

use super::{Delivered, ToolDef, Tools};
use crate::cielon::{Delegation, short};

pub(super) const TASK_STATUS: &str = "task_status";
pub(super) const CANCEL_TASK: &str = "cancel_task";
pub(super) const MESSAGE_NAVIGATOR: &str = "message_navigator";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode {
    Async,
    Wait,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Wake {
    #[default]
    Each,
    All,
}

impl Wake {
    fn wire(self) -> cielon_proto::CompletionWake {
        match self {
            Wake::Each => cielon_proto::CompletionWake::Always,
            Wake::All => cielon_proto::CompletionWake::SettledOnly,
        }
    }
}

#[derive(Deserialize, Default)]
pub(super) struct TaskStatusArgs {
    task: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct CancelTaskArgs {
    task: String,
}

#[derive(Deserialize)]
pub(super) struct MessageNavigatorArgs {
    #[serde(alias = "text")]
    message: String,
    #[serde(default, alias = "suggestRole")]
    suggest_role: Option<String>,
}

pub(super) struct Started {
    pub(super) task_id: String,
    pub(super) steered_active_turn: bool,
    pub(super) queued_for_slot: bool,
}

impl Started {
    pub(super) fn describe(&self, result: &mut Value, wait: bool) {
        result["taskId"] = json!(self.task_id);
        if self.queued_for_slot {
            result["queuedForSlot"] = json!(true);
        }
        if !wait {
            if self.queued_for_slot {
                result["status"] = json!("queued");
                result["note"] = json!(
                    "Queued for the next available worker slot; launches automatically when a running worker finishes and wakes you with the result."
                );
            } else {
                result["status"] = json!("running");
                result["note"] = json!(
                    "Running in the background. Carry on, or end your turn: this chat then reads as waiting, and you're woken with the result. Don't poll or wait for it."
                );
            }
        }
    }
}

pub(super) fn inherited_access(ceiling: AccessMode, modes: &[AccessMode]) -> AccessMode {
    if ceiling.is_full_access() {
        return ceiling;
    }
    let rank = |mode: &AccessMode| AccessMode::WITH_AUTO.iter().position(|m| m == mode).unwrap_or(0);
    modes
        .iter()
        .filter(|mode| rank(mode) <= rank(&ceiling))
        .max_by_key(|mode| rank(mode))
        .copied()
        .unwrap_or(ceiling)
}

const CREATE_CHAT: &str = "Delegate work to a child of your chat (kind subagent, the default): any connected provider (see list_harnesses), whichever you run on, on this device or another of the person's. Put the whole task in `prompt`. It runs in the background: this returns a taskId at once, you carry on or end your turn, your chat then reads as waiting, and Cielon wakes you with the result. Don't wait or poll. `mode: \"wait\"` blocks instead: only for something short you can't go on without. For several at once use create_chats (defaults to pipelined `wake: \"each\"`; in Navigator chats, excess workers past MaxConcurrent automatically queue in the engine and launch FIFO as slots free up). Delegation is one level deep: a chat that has a parent cannot create chats. kind side is a side conversation for the person; kind chat is a standalone session with no parent, on any device: only when the person asks for one, or the work has to live outside this chat. With cloud, the chat runs on a Cloud machine of its own (any built-in agent), from a Cloud chat or a project with a GitHub repository. Without a project, device or cwd it works in your own folder; name a project and/or device to put it elsewhere (catalogs are validated on that host).";
const CREATE_CHATS: &str = "Delegate to several children at once (create_chat's arguments per request, each with its prompt). Defaults to pipelined `wake: \"each\"` so you are woken as each child finishes (`wake: \"all\"` on each waits until every one has settled). In Navigator chats, excess workers past MaxConcurrent automatically queue in the engine and launch FIFO as running slots free up—dispatch the full wave in one batch instead of manually throttling. End your turn when you have nothing else to do. Results preserve request order and include per-request errors; successful requests are not rolled back.";
const SEND_MESSAGE: &str = "Send one of your child chats more work or a correction. Messages are attributed to your chat. A child that's idle starts a turn, one that's working reads it at its next step, and either way its result wakes you (mode async, the default: returns at once). mode 'wait' blocks for the reply instead; 'queue' holds it until the child's turn ends. Any other chat needs peer: true.";
const SEND_MESSAGES: &str = "Send messages to several of your child chats at once (send_message's arguments per request). Results preserve request order and include per-request errors; successful sends are not rolled back. Do not include dependent messages to the same chat.";
const WAIT_FOR_TURN: &str = "Block until a chat's turn settles: completed, awaitingInput, interrupted, errored, or timedOut. Your children's results come to you without it: end your turn and you're woken. Use it only when the person asked you to wait, or for a chat that isn't your child. Native pendingInput can be answered with respond_to_input; terminalActivity input must be handled in its terminal. Stale/offline activity is not completion.";

const WAIT_ON_BACKGROUND: &str = "Say that you'll wait on background commands your own tools started (a test run, a build), so this chat reads as waiting after your turn ends, until they end and you're woken. Pass the ids your tools gave them. Never for a dev server or a file watcher. Not for chats you delegated to: their tasks are waited on already, and their task ids aren't taken here. `waiting: false` takes a mark back.";

pub(super) fn adapt(tools: &mut Vec<ToolDef>, delegation: Delegation) {
    if delegation == Delegation::Off {
        return;
    }
    let parent = delegation == Delegation::Parent;
    let wake = json!({ "type": "string", "enum": ["each", "all"], "default": "each", "description": "When the result wakes you: each as it settles (with whatever else settled by then), or once all the tasks this turn started have." });
    let peer = json!({ "type": "boolean", "default": false, "description": "For a chat that isn't your child: set only when the person asked for this, when you're answering a message that chat sent you, or when there is no other way." });
    for tool in tools.iter_mut() {
        let properties = match tool.name {
            "create_chats" | "send_messages" => &mut tool.input_schema["properties"]["requests"]["items"]["properties"],
            _ => &mut tool.input_schema["properties"],
        };
        match tool.name {
            "create_chat" | "create_chats" if parent => {
                properties["mode"] = json!({ "type": "string", "enum": ["async", "wait"], "default": "async", "description": "With prompt, for a subagent: async returns a taskId at once and wakes you with the result; wait blocks until the first turn finishes and returns the reply." });
                properties["wake"] = wake.clone();
                if let Some(properties) = properties.as_object_mut() {
                    properties.remove("wait");
                }
                tool.description = if tool.name == "create_chat" { CREATE_CHAT } else { CREATE_CHATS };
            }
            "send_message" | "send_messages" => {
                properties["peer"] = peer.clone();
                if parent {
                    properties["mode"] = json!({ "type": "string", "enum": ["async", "wait", "run", "steer", "queue"], "default": "async" });
                    properties["wake"] = wake.clone();
                    if let Some(properties) = properties.as_object_mut() {
                        properties.remove("wait");
                    }
                    tool.description = if tool.name == "send_message" { SEND_MESSAGE } else { SEND_MESSAGES };
                }
            }
            "interrupt_chat" | "respond_to_input" | "archive_chat" => properties["peer"] = peer.clone(),
            "wait_for_turn" if parent => tool.description = WAIT_FOR_TURN,
            super::WAIT_ON_BACKGROUND if parent => tool.description = WAIT_ON_BACKGROUND,
            _ => {}
        }
    }
    if parent {
        tools.push(ToolDef {
            name: TASK_STATUS,
            description: "The work you delegated: each task's child chat, device, agent and status (queued, running, awaitingInput, completed, failed, cancelled), and whether its device can be reached now. You don't need it to get results: they wake you.",
            input_schema: json!({ "type": "object", "properties": {
                "task": { "type": "string", "description": "One task's id. Omit for all, newest first." }
            } }),
        });
        tools.push(ToolDef {
            name: CANCEL_TASK,
            description: "Take back a task you delegated: stops its child chat's turn, and its result no longer wakes you.",
            input_schema: json!({ "type": "object", "properties": {
                "task": { "type": "string", "description": "The task's id." }
            }, "required": ["task"] }),
        });
    }
    if delegation == Delegation::Child {
        tools.push(ToolDef {
            name: MESSAGE_NAVIGATOR,
            description: "Send a mid-turn update, escalation, or specialist request directly to your parent Navigator chat without ending your turn. Use this when you hit a blocker, discover something urgent affecting other parallel workers, or want the Navigator to dispatch another Fleet specialist (pass suggest_role, e.g. 'ui-and-visual-specialist' or 'reviewer'). For normal completion results, just end your turn — your final reply goes back automatically.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "message": {
                        "type": "string",
                        "description": "The mid-turn update, escalation, or specialist request to send to your parent Navigator."
                    },
                    "suggest_role": {
                        "type": "string",
                        "description": "Optional Fleet role slug to ask the Navigator to dispatch (e.g. 'ui-and-visual-specialist' or 'reviewer')."
                    }
                },
                "required": ["message"]
            }),
        });
    }
}

impl Tools {
    fn origin_chat(&self) -> Option<&str> {
        self.zeron.origin().chat_id.as_deref()
    }

    pub(super) fn is_delegate(&self, chat: &Chat) -> bool {
        self.delegation() == Delegation::Parent
            && chat.parent_chat_id.is_some()
            && chat.parent_chat_id.as_deref() == self.origin_chat()
            && chat.child_kind == Some(ChildKind::Subagent)
    }

    pub(super) async fn ensure_within_reach(&self, chat: &Chat, peer: bool) -> anyhow::Result<()> {
        if peer || self.delegation() == Delegation::Off {
            return Ok(());
        }
        let Some(origin) = self.origin_chat() else {
            return Ok(());
        };
        if chat.id == origin || chat.parent_chat_id.as_deref() == Some(origin) {
            return Ok(());
        }
        if self.delegation() == Delegation::Child
            && self
                .zeron
                .resolve_chat(origin)
                .await
                .ok()
                .and_then(|own| own.parent_chat_id)
                .is_some_and(|parent| parent == chat.id)
        {
            anyhow::bail!(
                "That chat delegated this work to you, and your final reply goes back to it by itself: put your result there and end your turn. Set peer: true only if it must hear something before you can finish."
            );
        }
        anyhow::bail!(
            "{} isn't your child chat. Work with the chats you created (create_chat starts one). Set peer: true only if the person asked you to act on it, you're answering a message it sent you, or there is no other way.",
            chat.title.as_deref().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(short(&chat.id)),
        )
    }

    pub(super) async fn delegate(
        &self,
        chat: &Chat,
        message_id: &str,
        wait: bool,
        wake: Wake,
        title: Option<&str>,
        steer: bool,
    ) -> anyhow::Result<Option<Started>> {
        if !self.is_delegate(chat) {
            return Ok(None);
        }
        let raw = self
            .zeron
            .call(
                methods::REGISTER_DELEGATED_TASK,
                json!({
                    "chatId": self.origin_chat(),
                    "childChatId": chat.id,
                    "messageId": message_id,
                    "mode": if wait { DelegationMode::Wait } else { DelegationMode::Async },
                    "completionWake": wake.wire(),
                    "title": title,
                    "steer": steer,
                }),
            )
            .await?;
        let steered_active_turn = raw
            .get("steeredActiveTurn")
            .and_then(Value::as_bool)
            .unwrap_or(steer);
        let queued_for_slot = raw
            .get("queuedForSlot")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let task: DelegatedTask = serde_json::from_value(raw)?;
        Ok(Some(Started {
            task_id: task.task_id,
            steered_active_turn,
            queued_for_slot: queued_for_slot || task.awaiting_slot,
        }))
    }

    pub(super) async fn enqueue_slot_command(
        &self,
        task_id: &str,
        command: &cielon_doc::SessionCommandPayload,
        mission_task_id: Option<&str>,
        is_reviewer: Option<bool>,
    ) -> anyhow::Result<bool> {
        let mut params = json!({
            "chatId": self.origin_chat(),
            "taskId": task_id,
            "action": "enqueueSlot",
            "command": command,
        });
        if let Some(tid) = mission_task_id {
            params["missionTaskId"] = json!(tid);
        }
        if let Some(rev) = is_reviewer {
            params["isReviewer"] = json!(rev);
        }
        let reply = self
            .zeron
            .call(methods::UPDATE_DELEGATED_TASK, params)
            .await?;
        Ok(reply["ok"] == true)
    }

    pub(super) async fn note_handed(&self, index: usize, chat: &str, title: Option<&str>, message: bool) {
        let Some(origin) = self.origin_chat() else { return };
        if let Err(error) = self
            .zeron
            .call(
                methods::NOTE_HANDED,
                json!({
                    "chatId": origin, "index": index, "handedChatId": chat,
                    "title": title.map(str::trim).filter(|t| !t.is_empty()), "message": message,
                }),
            )
            .await
        {
            tracing::debug!(%error, "the engine wasn't told which chat a call made");
        }
    }

    async fn update_task(&self, task_id: &str, action: &str, status: Option<DelegatedStatus>) -> anyhow::Result<bool> {
        let reply = self
            .zeron
            .call(
                methods::UPDATE_DELEGATED_TASK,
                json!({ "chatId": self.origin_chat(), "taskId": task_id, "action": action, "status": status }),
            )
            .await?;
        Ok(reply["ok"] == true)
    }

    pub(super) async fn sent_or_discard(
        &self,
        task: Option<&Started>,
        sent: anyhow::Result<Delivered>,
    ) -> anyhow::Result<Delivered> {
        if let (Err(_), Some(task)) = (&sent, task)
            && let Err(error) = self.update_task(&task.task_id, "discard", None).await
        {
            tracing::warn!(%error, "a task whose message wasn't sent couldn't be discarded");
        }
        sent
    }

    pub(super) async fn after_wait(&self, task: &Started, turn: Option<&Value>, result: &mut Value) {
        let updated = match turn.and_then(settled) {
            Some(status) => self.update_task(&task.task_id, "acknowledge", Some(status)).await,
            None => {
                result["note"] = json!(
                    "Not finished: it goes on in the background, and you're woken with the result once it is."
                );
                self.update_task(&task.task_id, "async", None).await
            }
        };
        if let Err(error) = updated {
            tracing::warn!(%error, "a delegated task couldn't be updated");
        }
    }

    pub(super) async fn acknowledge_turn(&self, chat: &Chat, turn: &Value) {
        let Some(status) = settled(turn).filter(|_| self.is_delegate(chat)) else {
            return;
        };
        let Ok(tasks) = self.delegated().await else {
            return;
        };
        for task in tasks.iter().filter(|t| t.task.child_chat_id == chat.id && t.task.holds_parent()) {
            if let Err(error) = self.update_task(&task.task.task_id, "acknowledge", Some(status)).await {
                tracing::warn!(%error, "a delegated task couldn't be updated");
            }
        }
    }

    async fn delegated(&self) -> anyhow::Result<Vec<DelegatedTaskView>> {
        Ok(serde_json::from_value(
            self.zeron
                .call(methods::LIST_DELEGATED_TASKS, json!({ "chatId": self.origin_chat() }))
                .await?,
        )?)
    }

    pub(super) async fn task_status(&self, args: TaskStatusArgs) -> anyhow::Result<Value> {
        let mut tasks = self.delegated().await?;
        if let Some(id) = args.task.as_deref() {
            tasks.retain(|t| t.task.task_id == id);
            anyhow::ensure!(!tasks.is_empty(), "no task {id:?} of this chat");
        }
        tasks.reverse();
        Ok(json!({
            "tasks": tasks.iter().map(|t| json!({
                "taskId": t.task.task_id,
                "chatId": t.task.child_chat_id,
                "deviceId": t.task.target_device_id,
                "title": t.task.title,
                "harness": t.task.harness,
                "model": t.task.model,
                "status": t.task.status,
                "awaitingSlot": t.task.awaiting_slot,
                "mode": t.task.mode,
                "delivery": t.task.delivery_state,
                "stopped": t.cohort == cielon_proto::CohortDisposition::Stopped,
                "unreachable": t.unreachable,
                "startedAt": t.task.created_at,
                "settledAt": t.task.settled_at,
            })).collect::<Vec<_>>()
        }))
    }

    pub(super) async fn cancel_task(&self, args: CancelTaskArgs) -> anyhow::Result<Value> {
        anyhow::ensure!(
            self.update_task(&args.task, "cancel", None).await?,
            "no task {:?} of this chat",
            args.task
        );
        Ok(json!({ "taskId": args.task, "status": "cancelled" }))
    }

    pub(super) async fn resolve_parent_navigator(&self) -> anyhow::Result<(Chat, Chat)> {
        let origin_id = self
            .origin_chat()
            .ok_or_else(|| anyhow::anyhow!("parent Navigator lookup requires a chat context"))?;
        let chats = self.zeron.chats().await?;
        let origin = chats
            .iter()
            .find(|c| c.id == origin_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("origin chat {} not found", short(origin_id)))?;
        let direct_parent_id = origin
            .parent_chat_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("This chat has no parent Navigator"))?;

        let mut cur = direct_parent_id;
        let mut seen = std::collections::HashSet::new();
        seen.insert(origin.id.as_str());
        while seen.insert(cur) {
            let Some(chat) = chats.iter().find(|c| c.id == cur) else {
                break;
            };
            if chat.is_navigator() {
                return Ok((origin, chat.clone()));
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

        let parent = chats
            .iter()
            .find(|c| c.id == direct_parent_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Parent Navigator chat not found"))?;
        Ok((origin, parent))
    }

    pub(super) async fn message_navigator(
        &self,
        args: MessageNavigatorArgs,
    ) -> anyhow::Result<Value> {
        let message = args.message.trim();
        anyhow::ensure!(!message.is_empty(), "message is empty");
        let (origin, nav_chat) = self.resolve_parent_navigator().await?;
        let (spaces, sessions) = tokio::try_join!(self.zeron.spaces(), self.zeron.sessions())?;
        let harnesses = self
            .zeron
            .harnesses_on(Some(&nav_chat.device_id))
            .await
            .unwrap_or_default();
        let space = nav_chat
            .space_id
            .as_deref()
            .and_then(|id| spaces.iter().find(|s| s.id == id));
        let baseline = crate::cielon::session_for(&sessions, &nav_chat);

        let origin_title = origin
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or("Subagent");
        let mut body = format!("[Subagent ping from {origin_title} ({})]", short(&origin.id));
        if let Some(role) = args
            .suggest_role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            body.push_str(&format!("\n[Suggested Fleet role: {role}]"));
        }
        body.push_str("\n\n");
        body.push_str(message);

        let live = baseline
            .as_ref()
            .map(|s| s.status)
            .unwrap_or(cielon_proto::SessionStatus::Idle);
        let mode = match live {
            cielon_proto::SessionStatus::Working => {
                let steerable = nav_chat
                    .config
                    .as_ref()
                    .and_then(|cfg| harnesses.iter().find(|h| h.id == cfg.harness))
                    .map(crate::cielon::HarnessInfo::steers_mid_turn)
                    .unwrap_or(false);
                if steerable { "steer" } else { "queue" }
            }
            cielon_proto::SessionStatus::AwaitingInput => "queue",
            cielon_proto::SessionStatus::Idle | cielon_proto::SessionStatus::Errored => "run",
        };
        let message_id = uuid::Uuid::new_v4().to_string();
        let delivered = self
            .deliver(
                &nav_chat,
                space,
                &harnesses,
                baseline.as_ref(),
                body,
                mode,
                message_id,
            )
            .await?;
        Ok(json!({
            "navigatorChatId": nav_chat.id,
            "navigatorTitle": nav_chat.title,
            "messageId": delivered.message_id,
            "sent": delivered.receipt,
        }))
    }
}

fn settled(turn: &Value) -> Option<DelegatedStatus> {
    match turn["outcome"].as_str()? {
        "completed" => Some(DelegatedStatus::Completed),
        "errored" => Some(DelegatedStatus::Failed),
        "interrupted" => Some(DelegatedStatus::Cancelled),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_access_steps_down_to_what_the_agent_has() {
        use AccessMode::*;
        assert_eq!(inherited_access(FullAccess, &[Supervised]), FullAccess);
        assert_eq!(inherited_access(Auto, &[Supervised, AutoAcceptEdits, FullAccess]), AutoAcceptEdits);
        assert_eq!(inherited_access(Auto, &[Supervised, Auto, FullAccess]), Auto);
        assert_eq!(inherited_access(AutoAcceptEdits, &[Supervised, FullAccess]), Supervised);
        assert_eq!(inherited_access(Supervised, &[FullAccess]), Supervised);
        assert_eq!(inherited_access(Supervised, &[]), Supervised);
    }
}
