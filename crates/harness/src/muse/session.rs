use super::{
    catalog,
    host::{Host, failed},
    normalize::{Normalizer, string, terminal},
    rpc::{Client, Inbound, command_id},
};
use crate::{HarnessError, SteerMessage, TurnControl};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::{AbortHandle, JoinSet},
};
use cielon_proto::{
    AgentEvent, DoneStatus, HarnessId, RunRequest, UserInputAnswer, UserInputQuestion,
};

pub(super) type Input =
    dyn Fn(Vec<UserInputQuestion>) -> oneshot::Receiver<Vec<UserInputAnswer>> + Send + Sync;

const MAX_INLINE_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
const OPEN_TIMEOUT: Duration = Duration::from_secs(60);

enum Pending {
    Prompt {
        turn: String,
        instructions_attached: bool,
        is_steer: bool,
    },
    Other(&'static str),
}

struct PendingDelivery {
    request_id: u64,
    command_id: String,
    turn_id: Option<String>,
}

pub(super) struct Runner {
    pub host: Host,
    client: Client,
    pub tx: mpsc::Sender<Result<AgentEvent, HarnessError>>,
    request: RunRequest,
    read_only: bool,
    session: String,
    root: String,
    assistant: String,
    norm: Normalizer,
    active: Option<String>,
    queued: VecDeque<String>,
    joined: HashSet<String>,
    first: bool,
    interrupting: bool,
    pub error: Option<String>,
    pending: HashMap<u64, Pending>,
    deliveries: VecDeque<PendingDelivery>,
    initial_message: bool,
    seen_messages: HashSet<String>,
    cumulative_usage: Option<(u64, u64)>,
    pub input: Option<Arc<Input>>,
    dialogs: JoinSet<()>,
    questions: HashMap<String, AbortHandle>,
    approvals: HashMap<String, Value>,
    asking: HashMap<String, AbortHandle>,
    pub turn: TurnControl,
    pub exe: Option<std::path::PathBuf>,
    lost_context: Option<String>,
    prompt_instructions: crate::PromptInstructions,
}

impl Runner {
    pub fn new(
        host: Host,
        tx: mpsc::Sender<Result<AgentEvent, HarnessError>>,
        request: RunRequest,
        read_only: bool,
    ) -> Self {
        let client = host.client();
        let root = workspace_root(Path::new(&request.cwd));
        let prompt_instructions = crate::PromptInstructions::new(
            HarnessId::Muse,
            request.system_instructions.as_deref(),
            request.resume.as_deref(),
            false,
        );
        Self {
            host,
            client,
            tx,
            request,
            read_only,
            session: String::new(),
            root,
            assistant: uuid::Uuid::new_v4().to_string(),
            norm: Normalizer::default(),
            active: None,
            queued: VecDeque::new(),
            joined: HashSet::new(),
            first: true,
            interrupting: false,
            error: None,
            pending: HashMap::new(),
            deliveries: VecDeque::new(),
            initial_message: true,
            seen_messages: HashSet::new(),
            cumulative_usage: None,
            input: None,
            dialogs: JoinSet::new(),
            questions: HashMap::new(),
            approvals: HashMap::new(),
            asking: HashMap::new(),
            turn: TurnControl::default(),
            exe: None,
            lost_context: None,
            prompt_instructions,
        }
    }

    async fn emit(&self, event: AgentEvent) -> Result<(), HarnessError> {
        self.tx
            .send(Ok(event))
            .await
            .map_err(|_| HarnessError::Protocol("Muse event consumer closed".into()))
    }

    async fn started(&self, model: String) -> Result<(), HarnessError> {
        self.emit(AgentEvent::SessionStarted {
            harness: HarnessId::Muse,
            model,
            tools: vec![],
            cwd: self.request.cwd.clone(),
            session_id: self.session.clone(),
            assistant_message_id: self.assistant.clone(),
        })
        .await
    }

    pub async fn finish(&mut self) -> Result<(), HarnessError> {
        if self.active.is_none() && !self.first {
            return Ok(());
        }
        self.active = None;
        self.queued.clear();
        self.joined.clear();
        self.deliveries.clear();
        self.first = false;
        self.dialogs.abort_all();
        let status = if self.error.is_some() {
            DoneStatus::Errored
        } else {
            DoneStatus::Interrupted
        };
        self.emit(AgentEvent::Done {
            status,
            result: None,
            error: self.error.clone(),
            session_id: (!self.session.is_empty()).then(|| self.session.clone()),
        })
        .await
    }

    fn model(&self) -> Option<&str> {
        self.request
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
    }

    fn approval_mode(&self) -> &'static str {
        if self.read_only {
            "denyUnmatched"
        } else if super::full_access(&self.request) {
            "allowAll"
        } else {
            "promptUnmatched"
        }
    }

    fn permission_profile(&self) -> &'static str {
        if super::full_access(&self.request) {
            ":unrestricted"
        } else {
            ":ask-me"
        }
    }

    fn config(&self) -> Option<Value> {
        session_mcp_config(
            self.request.mcp.as_ref(),
            &self.request.extra_mcp,
            self.host.granted.iter().any(|c| c == "sessionMcp"),
        )
    }

    async fn open(&mut self, backlog: &mut Vec<Inbound>) -> Result<Value, HarnessError> {
        self.host.initialize_with(self.read_only, true).await?;
        if let Some(id) = self.request.resume.clone() {
            let mut params = json!({
                "sessionId": id,
                "excludeItems": true,
                "permissionProfile": self.permission_profile(),
            });
            if let Some(config) = self.config() {
                params["config"] = config;
            }
            match self.host.call("session/resume", params, backlog).await? {
                Ok(result) => {
                    self.session = id;
                    let mode = json!({"sessionId": self.session, "mode": self.approval_mode()});
                    self.host
                        .call("session/setApprovalMode", mode, backlog)
                        .await?
                        .map_err(|f| failed("session/setApprovalMode", &f))?;
                    return Ok(result);
                }
                Err(failure) if matches!(failure.kind.as_str(), "sessionNotFound" | "notFound") => {
                    self.lost_context = Some(format!(
                        "Muse could not restore session {id}; starting a new session without the \
                         previous context: {}",
                        failure.message
                    ));
                    self.request.resume = None;
                }
                Err(failure) => return Err(failed("session/resume", &failure)),
            }
        }
        self.session = command_id();
        let mut params = json!({
            "sessionId": self.session,
            "workspaceRoot": self.root,
            "providerId": "meta",
            "approvalMode": self.approval_mode(),
        });
        if !self.read_only {
            params["permissionProfile"] = json!(self.permission_profile());
            if let Some(config) = self.config() {
                params["config"] = config;
            }
        }
        if let Some(model) = self.model() {
            params["modelId"] = json!(model);
        }
        let result = self
            .host
            .call("session/start", params, backlog)
            .await?
            .map_err(|f| failed("session/start", &f))?;
        if result["session"]["sessionId"] != self.session.as_str() {
            return Err(HarnessError::Protocol(
                "Muse started a different session than it was asked to".into(),
            ));
        }
        Ok(result)
    }

    pub async fn run(
        &mut self,
        steering: &mut mpsc::Receiver<SteerMessage>,
    ) -> Result<(), HarnessError> {
        let mut backlog = Vec::new();
        let opened = tokio::time::timeout(OPEN_TIMEOUT, self.open(&mut backlog))
            .await
            .map_err(|_| HarnessError::Protocol("Muse startup timed out".into()))??;
        let mut model = opened["session"]["modelId"].as_str().map(str::to_owned);
        if let Some(wanted) = self.model().map(str::to_owned)
            && model.as_deref() != Some(&wanted)
            && self.request.resume.is_some()
        {
            self.set_model(&wanted)?;
            model = Some(wanted);
        }
        self.norm.model = model.clone();
        self.started(model.unwrap_or_else(|| "default".into()))
            .await?;
        let lost_context = self.lost_context.take();
        if let Some(message) = lost_context.as_ref() {
            self.emit(AgentEvent::Error {
                message: message.clone(),
            })
            .await?;
        }
        self.prompt_instructions = crate::PromptInstructions::new(
            HarnessId::Muse,
            self.request.system_instructions.as_deref(),
            self.request.resume.as_deref(),
            lost_context.is_some(),
        );
        self.prompt_instructions.bind_session_id(&self.session);
        let (prompt, instructions_attached) = if self.read_only {
            (
                format!(
                    "{}\n\n<session_request>\n{}\n</session_request>",
                    crate::TITLE_INSTRUCTIONS,
                    self.request.prompt
                ),
                false,
            )
        } else {
            self.prompt_instructions.prepare(
                &self.request.prompt,
                crate::starts_with_slash_command(&self.request.prompt),
            )
        };
        let attachments = self.request.attachments.clone();
        let (_, turn) = self
            .submit(&prompt, &attachments, "queue", instructions_attached, false)
            .await?;
        self.active = Some(turn);
        for frame in backlog {
            self.frame(frame).await?;
        }
        let mut open = !self.read_only;
        loop {
            if !open && self.active.is_none() && self.pending.is_empty() {
                return Ok(());
            }
            tokio::select! {
                frame = self.host.next() => self.frame(frame?).await?,
                steer = steering.recv(), if open => match steer {
                    Some(steer) => self.steer(steer).await?,
                    None => open = false,
                },
                _ = self.turn.stop_requested() => self.stop(),
            }
        }
    }

    fn set_model(&mut self, model: &str) -> Result<(), HarnessError> {
        let id = self.client.request(
            "session/setModel",
            json!({"sessionId": self.session, "model": {"modelId": model, "providerId": "meta"}}),
        )?;
        self.pending.insert(id, Pending::Other("session/setModel"));
        Ok(())
    }

    async fn submit(
        &mut self,
        prompt: &str,
        attachments: &[String],
        if_busy: &str,
        instructions_attached: bool,
        is_steer: bool,
    ) -> Result<(u64, String), HarnessError> {
        let turn = command_id();
        let mut input = Vec::new();
        if !prompt.is_empty() {
            input.push(json!({"type": "text", "text": prompt}));
        }
        input.extend(load_images(attachments).await);
        if input.is_empty() {
            input.push(json!({"type": "text", "text": "(no message)"}));
        }
        let mut params = json!({
            "sessionId": self.session,
            "commandId": turn,
            "input": input,
            "displayText": if prompt.is_empty() { "Image attachment" } else { prompt },
            "ifBusy": if_busy,
        });
        if if_busy != "steer" {
            params["workspaceRoots"] = json!([self.root]);
        }
        if let Some(effort) = catalog::effort(self.request.reasoning) {
            params["reasoningEffort"] = json!(effort);
        }
        let id = self.client.request("turn/start", params)?;
        self.pending.insert(
            id,
            Pending::Prompt {
                turn: turn.clone(),
                instructions_attached,
                is_steer,
            },
        );
        Ok((id, turn))
    }

    async fn steer(&mut self, steer: SteerMessage) -> Result<(), HarnessError> {
        if let Some(next) = steer.config {
            let model_changed = next.model != self.request.model;
            self.request.model = next.model.clone();
            self.request.reasoning = next.reasoning;
            self.request.model_options = next.model_options.clone();
            if model_changed && let Some(model) = self.model().map(str::to_owned) {
                self.set_model(&model)?;
                self.norm.model = Some(model);
            }
        }
        let (delivered, instructions_attached) = if self.read_only {
            (steer.prompt.clone(), false)
        } else {
            self.prompt_instructions.prepare(
                &steer.prompt,
                crate::starts_with_slash_command(&steer.prompt),
            )
        };
        let (request_id, turn) = self
            .submit(
                &delivered,
                &steer.attachments,
                "steer",
                instructions_attached,
                true,
            )
            .await?;
        self.deliveries.push_back(PendingDelivery {
            request_id,
            command_id: turn.clone(),
            turn_id: None,
        });
        if self.active.is_none() {
            self.begin(turn);
        }
        Ok(())
    }

    fn begin(&mut self, turn: String) {
        self.active = Some(turn);
        self.queued.clear();
        self.joined.clear();
        self.interrupting = false;
        self.error = None;
        self.norm.reset();
    }

    fn stop(&mut self) {
        let Some(turn) = self.active.clone() else {
            return;
        };
        self.interrupting = true;
        for queued in self.queued.iter().cloned().collect::<Vec<_>>() {
            let _ = self.interrupt_turn(&queued);
        }
        for joined in self.joined.iter().cloned().collect::<Vec<_>>() {
            let _ = self.interrupt_turn(&joined);
        }
        let _ = self.interrupt_turn(&turn);
    }

    fn interrupt_turn(&mut self, turn: &str) -> Result<(), HarnessError> {
        let id = self.client.request(
            "turn/interrupt",
            json!({"sessionId": self.session, "turnId": turn}),
        )?;
        self.pending.insert(id, Pending::Other("turn/interrupt"));
        Ok(())
    }

    pub async fn interrupt(&mut self, grace: Duration) {
        self.dialogs.abort_all();
        if self.active.is_none() || self.session.is_empty() {
            return;
        }
        self.stop();
        let _ = tokio::time::timeout(grace, async {
            while self.active.is_some() {
                let Ok(frame) = self.host.next().await else {
                    break;
                };
                if self.frame(frame).await.is_err() {
                    break;
                }
            }
        })
        .await;
    }

    fn publish_background(&self) {
        self.turn.set_background(self.norm.running_subagents.len());
        self.turn.set_wakes_on_background(true);
        let mut ids: Vec<&String> = self.norm.running_subagents.iter().collect();
        ids.sort();
        self.turn.set_background_agents(
            ids.into_iter()
                .map(|id| cielon_proto::WaitingOn::runtime(id.clone(), cielon_proto::WaitingKind::Agent, "Subagent"))
                .collect(),
        );
    }

    fn owns(&self, turn: &str) -> bool {
        self.active.as_deref() == Some(turn)
            || self.joined.contains(turn)
            || self.queued.iter().any(|queued| queued == turn)
    }

    fn remove_delivery(&mut self, request_id: u64) {
        if let Some(pos) = self
            .deliveries
            .iter()
            .position(|delivery| delivery.request_id == request_id)
        {
            self.deliveries.remove(pos);
        }
    }

    async fn emit_steered(&mut self) -> Result<(), HarnessError> {
        let old = std::mem::replace(&mut self.assistant, uuid::Uuid::new_v4().to_string());
        self.emit(AgentEvent::Steered {
            assistant_message_id: Some(old),
            next_assistant_message_id: Some(self.assistant.clone()),
        })
        .await
    }

    async fn confirm_delivery(
        &mut self,
        command_id: Option<&str>,
        turn_id: Option<&str>,
    ) -> Result<(), HarnessError> {
        let pos = command_id
            .filter(|id| !id.is_empty())
            .and_then(|id| self.deliveries.iter().position(|d| d.command_id == id))
            .or_else(|| {
                turn_id.filter(|id| !id.is_empty()).and_then(|id| {
                    self.deliveries
                        .iter()
                        .position(|d| d.turn_id.as_deref() == Some(id))
                })
            });
        let removed = match pos {
            Some(pos) => self.deliveries.remove(pos),
            None => self.deliveries.pop_front(),
        };
        if removed.is_some() {
            self.emit_steered().await?;
        }
        Ok(())
    }

    async fn confirm_deliveries_for_turn(&mut self, turn: &str) -> Result<(), HarnessError> {
        while let Some(pos) = self
            .deliveries
            .iter()
            .position(|d| d.turn_id.as_deref() == Some(turn))
        {
            self.deliveries.remove(pos);
            self.emit_steered().await?;
        }
        Ok(())
    }

    async fn confirm_acknowledged_deliveries(&mut self) -> Result<(), HarnessError> {
        let mut idx = 0;
        while idx < self.deliveries.len() {
            if self.pending.contains_key(&self.deliveries[idx].request_id) {
                idx += 1;
            } else {
                self.deliveries.remove(idx);
                self.emit_steered().await?;
            }
        }
        Ok(())
    }

    async fn frame(&mut self, frame: Inbound) -> Result<(), HarnessError> {
        match frame {
            Inbound::Response { id, result } => self.response(id, result).await,
            Inbound::Notification { method, params } => self.notification(&method, params).await,
            Inbound::Request { .. } => Ok(()),
        }
    }

    async fn response(
        &mut self,
        id: u64,
        result: Result<Value, super::rpc::Failure>,
    ) -> Result<(), HarnessError> {
        let Some(pending) = self.pending.remove(&id) else {
            return Ok(());
        };
        match (pending, result) {
            (
                Pending::Prompt {
                    turn,
                    instructions_attached,
                    is_steer,
                },
                Ok(ack),
            ) => {
                self.prompt_instructions
                    .acknowledge_sent(instructions_attached);
                let absorbed = string(&ack, "turnId").to_owned();
                let is_queued = string(&ack, "disposition") == "queued";
                let target = if absorbed.is_empty() {
                    turn.clone()
                } else {
                    absorbed.clone()
                };
                if is_steer
                    && !target.is_empty()
                    && let Some(delivery) =
                        self.deliveries.iter_mut().find(|d| d.request_id == id)
                {
                    delivery.turn_id = Some(target.clone());
                }
                if self.active.is_none() {
                    if !target.is_empty() {
                        self.begin(target);
                    }
                } else if self.active.as_deref() == Some(turn.as_str()) {
                    if !absorbed.is_empty() && absorbed != turn {
                        self.joined.remove(&absorbed);
                        self.queued.retain(|queued| queued != &absorbed);
                        self.active = Some(absorbed);
                    }
                } else if is_queued {
                    if !target.is_empty() && self.active.as_deref() != Some(target.as_str()) {
                        self.joined.remove(&target);
                        if !self.queued.iter().any(|queued| queued == &target) {
                            self.queued.push_back(target);
                        }
                    }
                } else if !absorbed.is_empty() && !self.owns(&absorbed) {
                    self.joined.insert(absorbed);
                }
            }
            (
                Pending::Prompt {
                    turn,
                    is_steer,
                    ..
                },
                Err(failure),
            ) => {
                let message = format!("Muse could not take the message: {}", failure.message);
                if is_steer {
                    self.remove_delivery(id);
                } else {
                    self.initial_message = false;
                }
                if self.active.as_deref() == Some(&turn) {
                    if let Some(next) = self.queued.pop_front() {
                        self.active = Some(next);
                        self.emit(AgentEvent::Error { message }).await?;
                        return Ok(());
                    }
                    self.error = Some(message);
                    return self.end(DoneStatus::Errored).await;
                }
                self.emit(AgentEvent::Error { message }).await?;
            }
            (Pending::Other(method), Err(failure)) => {
                tracing::warn!(target: "cielon_harness::muse", %method, kind = %failure.kind, "{}", failure.message);
                if method == "session/setModel" {
                    self.emit(AgentEvent::Error {
                        message: format!("Muse kept its model: {}", failure.message),
                    })
                    .await?;
                }
            }
            (Pending::Other(_), Ok(_)) => {}
        }
        Ok(())
    }

    async fn notification(&mut self, method: &str, params: Value) -> Result<(), HarnessError> {
        if method == "usage/changed" {
            if let Some(usage) = super::account::MuseUsage::parse(&params) {
                self.emit(AgentEvent::PlanUsage {
                    windows: usage.windows(),
                    plan_label: Some(usage.tier)
                        .filter(|tier| tier.chars().any(|c| c.is_alphabetic())),
                })
                .await?;
            }
            return Ok(());
        }
        if string(&params, "sessionId") != self.session {
            return Ok(());
        }
        let turn = params["turnId"]
            .as_str()
            .or_else(|| params["item"]["turnId"].as_str())
            .map(str::to_owned);
        match method {
            "turn/started" => {
                let Some(turn) = turn else { return Ok(()) };
                if self.owns(&turn) {
                    return Ok(());
                }
                if self.active.is_some() {
                    self.joined.insert(turn);
                } else {
                    self.turn.note_wake();
                    self.begin(turn);
                    self.assistant = uuid::Uuid::new_v4().to_string();
                    self.started(
                        self.request
                            .model
                            .clone()
                            .unwrap_or_else(|| "default".into()),
                    )
                    .await?;
                }
            }
            "item/started" | "item/updated" | "item/completed" => {
                let item = &params["item"];
                let kind = string(item, "kind");
                let ours = turn.as_deref().is_none_or(|t| self.owns(t));
                if self.active.is_none() || !ours {
                    if matches!(kind, "subagent" | "workflow") {
                        for event in self.norm.item(item) {
                            if matches!(
                                &event,
                                AgentEvent::Subagent { event: inner, .. }
                                    if matches!(inner.as_ref(), AgentEvent::ApiUsage { .. })
                            ) {
                                self.emit(event).await?;
                            }
                        }
                        self.publish_background();
                    }
                    return Ok(());
                }
                if kind == "userMessage" {
                    if self.seen_messages.insert(string(item, "itemId").to_owned()) {
                        let cmd = item["commandId"].as_str();
                        let is_pending_steer = cmd
                            .filter(|id| !id.is_empty())
                            .is_some_and(|id| self.deliveries.iter().any(|d| d.command_id == id));
                        if self.initial_message && !is_pending_steer {
                            self.initial_message = false;
                        } else {
                            self.initial_message = false;
                            self.confirm_delivery(cmd, turn.as_deref()).await?;
                        }
                    }
                    return Ok(());
                }
                for event in self.norm.item(item) {
                    self.emit(event).await?;
                }
                self.publish_background();
            }
            "item/delta" => {
                if self.active.is_some() {
                    for event in self.norm.delta(&params) {
                        self.emit(event).await?;
                    }
                }
            }
            "turn/completed" => {
                let Some(turn) = turn else { return Ok(()) };
                if self.active.as_deref() == Some(&turn) {
                    let (status, error) = terminal(&params, self.interrupting);
                    if status == DoneStatus::Completed {
                        self.confirm_deliveries_for_turn(&turn).await?;
                        if let Some(next) = self.queued.pop_front() {
                            self.active = Some(next);
                            return Ok(());
                        }
                        self.confirm_acknowledged_deliveries().await?;
                    }
                    self.error = error;
                    self.end(status).await?;
                } else {
                    self.joined.remove(&turn);
                    if self.queued.iter().any(|queued| queued == &turn) {
                        self.queued.retain(|queued| queued != &turn);
                        let (status, error) = terminal(&params, self.interrupting);
                        if status == DoneStatus::Completed {
                            self.confirm_deliveries_for_turn(&turn).await?;
                        } else {
                            self.deliveries.retain(|delivery| {
                                delivery.turn_id.as_deref() != Some(turn.as_str())
                            });
                            if let Some(message) = error {
                                self.emit(AgentEvent::Error { message }).await?;
                            }
                        }
                    }
                }
            }
            "session/tokenUsage" if self.active.is_some() => {
                if let Some(model) = params["modelId"].as_str().filter(|m| !m.is_empty()) {
                    self.norm.model = Some(model.to_owned());
                }
                let (report, input, output) = token_usage_event(&mut self.cumulative_usage, &params);
                if let Some(report) = report {
                    self.emit(report).await?;
                }
                self.emit(AgentEvent::Usage {
                    input_tokens: input,
                    output_tokens: output,
                })
                .await?;
            }
            "session/contextUsage" => {
                self.emit(AgentEvent::ContextUsage {
                    tokens: params["usedTokens"].as_u64(),
                    window: params["windowTokens"].as_u64(),
                })
                .await?;
            }
            "approval/requested" | "approval/updated" => self.approve(&params)?,
            "approval/resolved" => {
                let id = string(&params, "approvalId");
                self.approvals.remove(id);
                if let Some(task) = self.asking.remove(id) {
                    task.abort();
                }
            }
            "userInput/requested" => self.ask(&params),
            "userInput/settled" => {
                if let Some(task) = self.questions.remove(string(&params, "userInputId")) {
                    task.abort();
                }
            }
            "view/gap" => {
                self.emit(AgentEvent::Error {
                    message: "Muse dropped part of this session's event stream".into(),
                })
                .await?;
            }
            _ => {}
        }
        Ok(())
    }

    async fn end(&mut self, status: DoneStatus) -> Result<(), HarnessError> {
        self.active = None;
        self.first = false;
        self.initial_message = false;
        self.queued.clear();
        self.joined.clear();
        self.interrupting = false;
        self.deliveries
            .retain(|delivery| self.pending.contains_key(&delivery.request_id));
        let mut error = self.error.take();
        if let (Some(said), Some(exe)) = (error.as_deref(), self.exe.as_deref())
            && super::account::says_signed_out(said)
        {
            error = Some(super::account::explain_no_models(exe, &self.request.env, said).await);
        }
        self.emit(AgentEvent::Done {
            status,
            result: None,
            error,
            session_id: Some(self.session.clone()),
        })
        .await?;
        self.norm.reset();
        Ok(())
    }

    fn approve(&mut self, params: &Value) -> Result<(), HarnessError> {
        let approval = string(params, "approvalId").to_owned();
        let requirement = params["currentRequirementId"].clone();
        if approval.is_empty() || requirement.is_null() {
            return Ok(());
        }
        let stages = params["subject"]["stages"].as_array();
        let stage = stages
            .into_iter()
            .flatten()
            .find(|stage| stage["requirementId"] == requirement);
        if stage.is_some_and(|stage| string(&stage["resolution"], "kind") != "unresolved")
            || self.approvals.get(&approval) == Some(&requirement)
        {
            return Ok(());
        }
        self.approvals.insert(approval.clone(), requirement.clone());
        let choices = params["availableChoices"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let pick = |decision: &str, scope: Option<&str>| {
            choices
                .iter()
                .find(|choice| {
                    string(choice, "decision") == decision
                        && scope.is_none_or(|scope| string(choice, "scope") == scope)
                })
                .cloned()
        };
        let once = pick("approved", Some("once")).or_else(|| pick("approved", None));
        let deny = pick("denied", None).or_else(|| pick("abort", None));
        let decide = {
            let client = self.client.clone();
            let session = self.session.clone();
            let approval = approval.clone();
            move |choice: Option<Value>| {
                let Some(choice) = choice else {
                    tracing::warn!(target: "cielon_harness::muse", "Muse offered no usable approval choice");
                    return Ok(None);
                };
                client
                    .request(
                        "approval/decide",
                        json!({
                            "sessionId": session,
                            "approvalId": approval,
                            "requirementId": requirement,
                            "choiceId": choice["choiceId"],
                        }),
                    )
                    .map(Some)
            }
        };
        let input = self.input.clone();
        let ask = !self.read_only && !super::full_access(&self.request);
        let Some(input) = input.filter(|_| ask) else {
            let choice = if self.read_only || ask {
                deny
            } else {
                once.or_else(|| pick("approvedForSession", None))
                    .or_else(|| pick("approvedPolicyAmendment", Some("session")))
            };
            if let Some(id) = decide(choice)? {
                self.pending.insert(id, Pending::Other("approval/decide"));
            }
            return Ok(());
        };
        let question = approval_question(params, stage);
        let answers = (input)(vec![question.clone()]);
        let task = self.dialogs.spawn(async move {
            let answers = answers.await.unwrap_or_default();
            let choice = if crate::approval::approved(&question, &answers) {
                once
            } else {
                deny
            };
            let _ = decide(choice);
        });
        if let Some(previous) = self.asking.insert(approval, task) {
            previous.abort();
        }
        Ok(())
    }

    fn ask(&mut self, params: &Value) {
        let user_input = string(params, "userInputId").to_owned();
        let client = self.client.clone();
        let session = self.session.clone();
        let Some(input) = self.input.clone().filter(|_| !self.read_only) else {
            let _ = client.request(
                "userInput/cancel",
                json!({"sessionId": session, "userInputId": user_input,
                       "reason": "This run cannot ask the user."}),
            );
            return;
        };
        let raw: Vec<Value> = params["questions"].as_array().cloned().unwrap_or_default();
        let questions: Vec<UserInputQuestion> = raw
            .iter()
            .map(|q| UserInputQuestion {
                note: None,
                id: string(q, "id").into(),
                header: string(q, "header").into(),
                question: string(q, "question").into(),
                options: q["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|o| o["label"].as_str().map(str::to_owned))
                    .collect(),
                multi_select: q["selection"]["mode"] == "multiple",
                prefill: None,
                multiline: false,
            })
            .collect();
        let answers = (input)(questions.clone());
        let id = user_input.clone();
        let task = self.dialogs.spawn(async move {
            let answers = answers.await.unwrap_or_default();
            if answers.is_empty() {
                let _ = client.request(
                    "userInput/cancel",
                    json!({"sessionId": session, "userInputId": id,
                           "reason": "The user dismissed the questions without answering."}),
                );
                return;
            }
            let answers: Vec<Value> = questions
                .iter()
                .map(|question| {
                    let labels = answers
                        .iter()
                        .find(|a| a.question_id == question.id)
                        .map(|a| a.labels.clone())
                        .unwrap_or_default();
                    answer(question, &labels)
                })
                .collect();
            let _ = client.request(
                "userInput/answer",
                json!({"sessionId": session, "userInputId": id, "answers": answers}),
            );
        });
        self.questions.insert(user_input, task);
    }
}

fn token_usage_event(
    cumulative_usage: &mut Option<(u64, u64)>,
    params: &Value,
) -> (Option<AgentEvent>, u64, u64) {
    let usage = &params["usage"];
    let input = params["promptTokens"]
        .as_u64()
        .or_else(|| usage["inputTokens"].as_u64())
        .unwrap_or(0);
    let output = usage["outputTokens"].as_u64().unwrap_or(0);
    let read = usage["cacheReadTokens"]
        .as_u64()
        .or_else(|| usage["cachedTokens"].as_u64())
        .unwrap_or(0)
        .min(input);
    let write = usage["cacheWriteTokens"]
        .as_u64()
        .unwrap_or(0)
        .min(input - read);
    let cumulative = &params["cumulative"];
    let cost = &cumulative["cost"];
    let partial = cost["partial"] == true;
    let nanos = crate::api_usage::nanos(&cost["usd"]);
    let total = cumulative["totalTokens"].as_u64();
    let previous = *cumulative_usage;
    let count = input.saturating_add(output);
    // A resumed session's first cumulative cost can include older turns.
    // When `partial` is false and the provider supplies an authoritative
    // cumulative USD total matching this step's token delta, apply the
    // remaining delta directly (even when 0 because earlier list-rate
    // estimates already met or exceeded `nanos`) instead of re-estimating.
    let known_cost = if partial || nanos == 0 {
        None
    } else {
        match (total, previous) {
            (Some(n), None) if n == count => Some(nanos),
            (Some(n), Some((before, paid))) if n.saturating_sub(before) == count => {
                Some(nanos.saturating_sub(paid))
            }
            _ => None,
        }
    };
    let model = params["modelId"].as_str().unwrap_or_default();
    let mut billed_cost = 0u64;
    let api_event = if total.is_none_or(|n| previous.is_none_or(|(p, _)| n > p)) {
        let base = cielon_proto::ApiUsage {
            input: input - read - write,
            cache_read: read,
            cache_write: write,
            output,
            cost_nanos: known_cost.unwrap_or(0),
            ..Default::default()
        };
        let report = match known_cost {
            Some(0) => (base.tokens() > 0).then(|| AgentEvent::ApiUsage {
                model: model.trim().to_owned(),
                usage: base,
            }),
            _ => crate::api_usage::event(model, base),
        };
        if let Some(AgentEvent::ApiUsage { usage, .. }) = &report {
            billed_cost = usage.cost_nanos;
        }
        report
    } else {
        None
    };
    if let Some(n) = total {
        let next_total = previous.map_or(n, |(p, _)| p.max(n));
        let next_paid = match previous {
            None => billed_cost.max(nanos),
            Some((_, p)) => p
                .saturating_add(billed_cost)
                .max(if !partial && api_event.is_some() {
                    nanos
                } else {
                    p
                }),
        };
        *cumulative_usage = Some((next_total, next_paid));
    }
    (api_event, input, output)
}

fn approval_question(params: &Value, stage: Option<&Value>) -> UserInputQuestion {
    let subject = &params["subject"];
    match string(subject, "kind") {
        "shell" => {
            let command = string(subject, "command");
            let staged = stage.filter(|s| s["totalStages"].as_u64().unwrap_or(1) > 1);
            let Some(stage) = staged else {
                return crate::approval::command("Muse", command);
            };
            let argv: Vec<&str> = stage["argv"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            crate::approval::question(
                "Approve command",
                format!(
                    "Muse wants to run `{}` (step {} of {} in `{command}`). Allow it?",
                    argv.join(" "),
                    stage["position"].as_u64().unwrap_or(1),
                    stage["totalStages"].as_u64().unwrap_or(1),
                ),
            )
        }
        _ => {
            let path = subject["path"]
                .as_str()
                .or_else(|| subject["filePath"].as_str());
            match path {
                Some(path) => crate::approval::edit("Muse", &[path]),
                None => crate::approval::tool("Muse", string(params, "toolName"), None),
            }
        }
    }
}

fn answer(question: &UserInputQuestion, labels: &[String]) -> Value {
    let (selected, free): (Vec<&String>, Vec<&String>) = labels
        .iter()
        .partition(|label| question.options.contains(label));
    let free_text: String = free
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(500)
        .collect();
    let mut answer = json!({"questionId": question.id});
    match (question.multi_select, selected.as_slice()) {
        (_, []) => {}
        (false, [first, ..]) => answer["selectedLabel"] = json!(first),
        (true, all) => answer["selectedLabels"] = json!(all),
    }
    if !free_text.is_empty() {
        answer[if selected.is_empty() {
            "freeText"
        } else {
            "note"
        }] = json!(free_text);
    } else if selected.is_empty() {
        answer["freeText"] = json!("(no answer)");
    }
    answer
}

fn workspace_root(cwd: &Path) -> String {
    std::fs::canonicalize(cwd)
        .unwrap_or_else(|_| cwd.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

async fn load_images(paths: &[String]) -> Vec<Value> {
    use base64::Engine as _;
    let mut parts = Vec::new();
    for path in paths {
        let owned = std::path::PathBuf::from(path);
        let read = tokio::task::spawn_blocking(move || {
            crate::bounded_file::read_if_header(&owned, MAX_INLINE_IMAGE_BYTES, 12, |head| {
                if head.is_empty() {
                    return None;
                }
                media_type(&owned, head)
            })
            .map(|found| {
                found.map(|(media, bytes)| {
                    json!({
                        "type": "image",
                        "base64Data": base64::engine::general_purpose::STANDARD.encode(&bytes),
                        "mediaType": media,
                    })
                })
            })
        })
        .await;
        if let Ok(Ok(Some(part))) = read {
            parts.push(part);
        }
    }
    parts
}

fn media_type(path: &Path, bytes: &[u8]) -> Option<&'static str> {
    let by_extension = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        _ => None,
    };
    by_extension.or(match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(multi: bool) -> UserInputQuestion {
        UserInputQuestion {
            note: None,
            id: "q".into(),
            header: "h".into(),
            question: "?".into(),
            options: vec!["Yes".into(), "No".into()],
            multi_select: multi,
            prefill: None,
            multiline: false,
        }
    }

    #[test]
    fn answers_select_offered_labels_and_carry_the_rest_as_text() {
        assert_eq!(
            answer(&question(false), &["Yes".into()]),
            json!({"questionId":"q","selectedLabel":"Yes"})
        );
        assert_eq!(
            answer(&question(true), &["Yes".into(), "No".into()]),
            json!({"questionId":"q","selectedLabels":["Yes","No"]})
        );
        assert_eq!(
            answer(&question(false), &["Maybe later".into()]),
            json!({"questionId":"q","freeText":"Maybe later"})
        );
        assert_eq!(
            answer(&question(false), &["No".into(), "because".into()]),
            json!({"questionId":"q","selectedLabel":"No","note":"because"})
        );
        assert_eq!(
            answer(&question(false), &[]),
            json!({"questionId":"q","freeText":"(no answer)"})
        );
    }

    #[test]
    fn images_are_typed_by_extension_or_magic() {
        assert_eq!(media_type(Path::new("a.PNG"), b""), Some("image/png"));
        assert_eq!(
            media_type(Path::new("paste"), &[0xFF, 0xD8, 0xFF, 0]),
            Some("image/jpeg")
        );
        assert_eq!(media_type(Path::new("a.svg"), b"<svg"), None);
    }

    #[test]
    fn token_usage_partial_zero_cost_does_not_double_count_final_cumulative_cost() {
        let cost_of = |ev: Option<AgentEvent>| match ev {
            Some(AgentEvent::ApiUsage { usage, .. }) => usage.cost_nanos,
            other => panic!("expected ApiUsage, got {other:?}"),
        };

        // 1) partial:true zero-cost estimates step 1 at list rate ($0.003),
        // then partial:false cumulative $0.005 bills only the remaining $0.002.
        let mut wm = None;
        let (first, _, _) = token_usage_event(
            &mut wm,
            &json!({
                "modelId": "claude-sonnet-5",
                "usage": {"inputTokens": 1000, "outputTokens": 100},
                "cumulative": {"totalTokens": 1100, "cost": {"partial": true, "usd": 0}}
            }),
        );
        let first_cost = cost_of(first);
        assert_eq!(first_cost, 3_000_000);

        // Duplicate finalized snapshot with identical totalTokens emits nothing
        // and does not inflate the paid watermark above what was billed.
        let (dup, _, _) = token_usage_event(
            &mut wm,
            &json!({
                "modelId": "claude-sonnet-5",
                "usage": {"inputTokens": 1000, "outputTokens": 100},
                "cumulative": {"totalTokens": 1100, "cost": {"partial": false, "usd": 0.0035}}
            }),
        );
        assert_eq!(dup, None);

        let (second, _, _) = token_usage_event(
            &mut wm,
            &json!({
                "modelId": "claude-sonnet-5",
                "usage": {"inputTokens": 500, "outputTokens": 100},
                "cumulative": {"totalTokens": 1700, "cost": {"partial": false, "usd": 0.005}}
            }),
        );
        let second_cost = cost_of(second);
        assert_eq!(second_cost, 2_000_000);
        assert_eq!(first_cost + second_cost, 5_000_000);

        // 2) If final cumulative USD ($0.0025) is <= prior list-rate estimate ($0.003),
        // step 2 must NOT re-trigger list-rate estimation; it emits 0 extra cost.
        let mut lower = None;
        let (s1, _, _) = token_usage_event(
            &mut lower,
            &json!({
                "modelId": "claude-sonnet-5",
                "usage": {"inputTokens": 1000, "outputTokens": 100},
                "cumulative": {"totalTokens": 1100, "cost": {"partial": true, "usd": 0}}
            }),
        );
        assert_eq!(cost_of(s1), 3_000_000);
        let (s2, _, _) = token_usage_event(
            &mut lower,
            &json!({
                "modelId": "claude-sonnet-5",
                "usage": {"inputTokens": 500, "outputTokens": 100},
                "cumulative": {"totalTokens": 1700, "cost": {"partial": false, "usd": 0.0025}}
            }),
        );
        assert_eq!(cost_of(s2), 0);
        assert_eq!(lower, Some((1700, 3_000_000)));

        // 3) Resumed session anchors cumulative paid watermark without billing old turns.
        let mut resumed = None;
        let (r1, _, _) = token_usage_event(
            &mut resumed,
            &json!({
                "modelId": "claude-sonnet-5",
                "usage": {"inputTokens": 500, "outputTokens": 100},
                "cumulative": {"totalTokens": 50600, "cost": {"partial": false, "usd": 0.25}}
            }),
        );
        assert_eq!(cost_of(r1), 2_000_000);
        let (r2, _, _) = token_usage_event(
            &mut resumed,
            &json!({
                "modelId": "claude-sonnet-5",
                "usage": {"inputTokens": 500, "outputTokens": 100},
                "cumulative": {"totalTokens": 51200, "cost": {"partial": false, "usd": 0.252}}
            }),
        );
        assert_eq!(cost_of(r2), 2_000_000);
    }
}

fn session_mcp_config(
    mcp: Option<&cielon_proto::McpServer>,
    extras: &[cielon_proto::McpServer],
    session_mcp: bool,
) -> Option<Value> {
    if mcp.is_none() && extras.is_empty() {
        return None;
    }
    if !session_mcp {
        tracing::warn!(
            target: "cielon_harness::muse",
            "this Muse Code build cannot take session MCP servers; running without Cielon's"
        );
        return None;
    }
    let mut servers = serde_json::Map::new();
    for server in extras.iter().chain(mcp) {
        servers.insert(
            server.name.clone(),
            json!({
                "transport": "stdio",
                "command": server.command,
                "args": server.args,
                "env": server.env,
                "mode": "optional",
            }),
        );
    }
    Some(json!({ "mcpServers": servers }))
}

#[cfg(test)]
mod session_mcp_tests {
    use super::*;

    #[test]
    fn session_mcp_config_adds_plugin_servers_beside_cielon() {
        let cielon = cielon_proto::McpServer {
            name: "cielon".into(),
            command: "/opt/cielon/cielon".into(),
            args: vec!["mcp".into()],
            env: Default::default(),
            http: None,
        };
        let extra = cielon_proto::McpServer {
            name: "plugin-focus".into(),
            command: "/data/plugins/.loaded/focus/0123/bin/server".into(),
            args: vec![],
            env: [("FOCUS".to_owned(), "1".to_owned())].into_iter().collect(),
            http: None,
        };
        assert_eq!(session_mcp_config(None, &[], true), None);
        assert_eq!(
            session_mcp_config(Some(&cielon), std::slice::from_ref(&extra), false),
            None
        );
        let config = session_mcp_config(Some(&cielon), std::slice::from_ref(&extra), true).unwrap();
        assert_eq!(config["mcpServers"]["cielon"]["command"], "/opt/cielon/cielon");
        assert_eq!(
            config["mcpServers"]["plugin-focus"],
            json!({
                "transport": "stdio",
                "command": "/data/plugins/.loaded/focus/0123/bin/server",
                "args": [],
                "env": { "FOCUS": "1" },
                "mode": "optional",
            })
        );
        let only = session_mcp_config(None, &[extra], true).unwrap();
        assert_eq!(only["mcpServers"].as_object().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn load_images_skips_huge_and_special_files_without_reading_them() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nbody").unwrap();

        let huge = dir.path().join("archive.tar");
        let file = std::fs::File::create(&huge).unwrap();
        file.set_len(2 * 1024 * 1024 * 1024).unwrap();
        drop(file);

        let mut paths = vec![huge.display().to_string(), png.display().to_string()];
        #[cfg(unix)]
        {
            let zero = dir.path().join("zero.png");
            std::os::unix::fs::symlink("/dev/zero", &zero).unwrap();
            paths.push(zero.display().to_string());
        }

        let parts = load_images(&paths).await;
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0]["mediaType"], "image/png");
    }

    #[cfg(unix)]
    async fn test_runner() -> (
        tempfile::TempDir,
        Runner,
        mpsc::Receiver<Result<AgentEvent, HarnessError>>,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("fake-muse");
        std::fs::write(&exe, "#!/bin/sh\nexec cat >/dev/null\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let host = Host::spawn(
            &exe,
            dir.path(),
            super::super::host::Mode::Session {
                sandbox: false,
                code_mode: false,
            },
            &Default::default(),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel(64);
        let request = RunRequest {
            prompt: "initial".into(),
            harness: Some(HarnessId::Muse),
            model: Some("muse-spark".into()),
            reasoning: None,
            model_options: Default::default(),
            cwd: dir.path().display().to_string(),
            sandbox: cielon_proto::SandboxLevel::WorkspaceWrite,
            auto_approve: true,
            access: cielon_proto::AccessMode::FullAccess,
            plan: false,
            code_mode: false,
            zeron_mcp_only: false,
            resume: None,
            attachments: Vec::new(),
            worktree: None,
            mcp: None,
            extra_mcp: Vec::new(),
            env: Default::default(),
            system_instructions: None,
            disable_native_subagents: false,
        };
        let mut runner = Runner::new(host, tx, request, false);
        runner.session = "ses-1".into();
        (dir, runner, rx)
    }

    #[cfg(unix)]
    fn drain_events(rx: &mut mpsc::Receiver<Result<AgentEvent, HarnessError>>) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        while let Ok(item) = rx.try_recv() {
            events.push(item.unwrap());
        }
        events
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn queued_steer_keeps_streaming_past_initial_turn_completion_until_queued_turn_finishes() {
        let (_dir, mut runner, mut rx) = test_runner().await;

        let (init_id, init_turn) = runner
            .submit("initial", &[], "queue", false, false)
            .await
            .unwrap();
        runner.active = Some(init_turn.clone());
        runner
            .frame(Inbound::Response {
                id: init_id,
                result: Ok(json!({
                    "commandId": init_turn,
                    "turnId": init_turn,
                    "disposition": "started"
                })),
            })
            .await
            .unwrap();
        // Initial userMessage + assistant text.
        runner
            .frame(Inbound::Notification {
                method: "item/completed".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "item": {
                        "itemId": "u1",
                        "kind": "userMessage",
                        "turnId": init_turn,
                        "commandId": init_turn,
                        "revision": 1,
                        "status": "completed",
                        "text": "initial"
                    }
                }),
            })
            .await
            .unwrap();
        runner
            .frame(Inbound::Notification {
                method: "item/completed".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "item": {
                        "itemId": "m1",
                        "kind": "agentMessage",
                        "turnId": init_turn,
                        "revision": 1,
                        "status": "completed",
                        "text": "first reply"
                    }
                }),
            })
            .await
            .unwrap();

        // Steer arrives while initial turn is active and Muse queues it as a follow-up turn.
        runner.steer(SteerMessage::text("follow-up")).await.unwrap();
        let steer_id = runner.deliveries.back().unwrap().request_id;
        let steer_cmd = runner.deliveries.back().unwrap().command_id.clone();
        runner
            .frame(Inbound::Response {
                id: steer_id,
                result: Ok(json!({
                    "commandId": steer_cmd,
                    "turnId": "turn-queued-2",
                    "disposition": "queued"
                })),
            })
            .await
            .unwrap();

        // Early item for the queued turn arriving before turn 1 completes is still recognized.
        runner
            .frame(Inbound::Notification {
                method: "item/started".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "item": {
                        "itemId": "m2",
                        "kind": "agentMessage",
                        "turnId": "turn-queued-2",
                        "revision": 1,
                        "status": "inProgress",
                        "text": ""
                    }
                }),
            })
            .await
            .unwrap();

        // Initial turn completes: queued follow-up turn is promoted; NO Done or premature Steered yet.
        runner
            .frame(Inbound::Notification {
                method: "turn/completed".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "turnId": init_turn,
                    "terminal": "completed"
                }),
            })
            .await
            .unwrap();

        assert_eq!(runner.active.as_deref(), Some("turn-queued-2"));
        assert!(runner.queued.is_empty());
        let before_followup = drain_events(&mut rx);
        assert!(
            !before_followup
                .iter()
                .any(|ev| matches!(ev, AgentEvent::Done { .. } | AgentEvent::Steered { .. })),
            "must not emit Done or Steered before queued turn runs: {before_followup:?}"
        );

        // Queued turn now delivers its userMessage, streams text, and completes.
        runner
            .frame(Inbound::Notification {
                method: "item/completed".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "item": {
                        "itemId": "u2",
                        "kind": "userMessage",
                        "turnId": "turn-queued-2",
                        "commandId": steer_cmd,
                        "revision": 1,
                        "status": "completed",
                        "text": "follow-up"
                    }
                }),
            })
            .await
            .unwrap();
        runner
            .frame(Inbound::Notification {
                method: "item/delta".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "itemId": "m2",
                    "field": "text",
                    "delta": "second reply"
                }),
            })
            .await
            .unwrap();
        runner
            .frame(Inbound::Notification {
                method: "turn/completed".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "turnId": "turn-queued-2",
                    "terminal": "completed"
                }),
            })
            .await
            .unwrap();

        let after_followup = drain_events(&mut rx);
        assert!(
            after_followup
                .iter()
                .any(|ev| matches!(ev, AgentEvent::Steered { .. })),
            "queued steer must confirm delivery: {after_followup:?}"
        );
        assert!(
            after_followup
                .iter()
                .any(|ev| matches!(ev, AgentEvent::TextDelta { text } if text.contains("second reply"))),
            "queued turn text must stream: {after_followup:?}"
        );
        assert!(matches!(
            after_followup.last(),
            Some(AgentEvent::Done {
                status: DoneStatus::Completed,
                ..
            })
        ));
        assert_eq!(runner.active, None);
        runner.host.shutdown(Duration::from_millis(100)).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn interrupted_turn_does_not_promote_queued_follow_up() {
        let (_dir, mut runner, mut rx) = test_runner().await;

        let (init_id, init_turn) = runner
            .submit("initial", &[], "queue", false, false)
            .await
            .unwrap();
        runner.active = Some(init_turn.clone());
        runner
            .frame(Inbound::Response {
                id: init_id,
                result: Ok(json!({ "turnId": init_turn, "disposition": "started" })),
            })
            .await
            .unwrap();

        runner.steer(SteerMessage::text("queued")).await.unwrap();
        let steer_id = runner.deliveries.back().unwrap().request_id;
        runner
            .frame(Inbound::Response {
                id: steer_id,
                result: Ok(json!({ "turnId": "turn-queued-2", "disposition": "queued" })),
            })
            .await
            .unwrap();

        runner.stop();
        runner
            .frame(Inbound::Notification {
                method: "turn/completed".into(),
                params: json!({
                    "sessionId": "ses-1",
                    "turnId": init_turn,
                    "terminal": "cancelled"
                }),
            })
            .await
            .unwrap();

        assert_eq!(runner.active, None);
        assert!(runner.queued.is_empty());
        let events = drain_events(&mut rx);
        assert!(matches!(
            events.last(),
            Some(AgentEvent::Done {
                status: DoneStatus::Interrupted,
                ..
            })
        ));
        runner.host.shutdown(Duration::from_millis(100)).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_initial_prompt_and_out_of_order_failing_steer_do_not_mis_pop_other_steers() {
        let (_dir, mut runner, mut rx) = test_runner().await;

        // 1) Initial prompt is in flight when a steer is sent; initial prompt fails after the steer
        //    has already been accepted as a queued follow-up turn. The failed initial prompt must
        //    NEVER pop the steer's delivery entry.
        let (init_id, init_turn) = runner
            .submit("initial", &[], "queue", false, false)
            .await
            .unwrap();
        runner.active = Some(init_turn.clone());

        runner.steer(SteerMessage::text("steer-1")).await.unwrap();
        let steer1_id = runner.deliveries.back().unwrap().request_id;
        let steer1_cmd = runner.deliveries.back().unwrap().command_id.clone();
        runner
            .frame(Inbound::Response {
                id: steer1_id,
                result: Ok(json!({
                    "commandId": steer1_cmd,
                    "turnId": "turn-steer-1",
                    "disposition": "queued"
                })),
            })
            .await
            .unwrap();

        runner
            .frame(Inbound::Response {
                id: init_id,
                result: Err(super::super::rpc::Failure {
                    kind: "rejected".into(),
                    message: "initial rejected".into(),
                }),
            })
            .await
            .unwrap();
        assert_eq!(runner.deliveries.len(), 1);
        assert_eq!(runner.deliveries[0].request_id, steer1_id);
        assert_eq!(runner.active.as_deref(), Some("turn-steer-1"));

        // 2) Two more steers are sent; the newer steer fails out of order before the older steer's
        //    response arrives. Only the failing steer's delivery entry is removed.
        runner.steer(SteerMessage::text("steer-2")).await.unwrap();
        let steer2_id = runner.deliveries.back().unwrap().request_id;
        let steer2_cmd = runner.deliveries.back().unwrap().command_id.clone();

        runner.steer(SteerMessage::text("steer-3-fails")).await.unwrap();
        let steer3_id = runner.deliveries.back().unwrap().request_id;
        assert_eq!(runner.deliveries.len(), 3);

        // Steer 3 fails out of order.
        runner
            .frame(Inbound::Response {
                id: steer3_id,
                result: Err(super::super::rpc::Failure {
                    kind: "invalid".into(),
                    message: "bad steer 3".into(),
                }),
            })
            .await
            .unwrap();
        assert_eq!(
            runner
                .deliveries
                .iter()
                .map(|d| d.request_id)
                .collect::<Vec<_>>(),
            vec![steer1_id, steer2_id],
            "failing steer 3 must remove only its own delivery entry"
        );

        // Steer 2 succeeds into the active turn.
        runner
            .frame(Inbound::Response {
                id: steer2_id,
                result: Ok(json!({
                    "commandId": steer2_cmd,
                    "turnId": "turn-steer-1",
                    "disposition": "steered"
                })),
            })
            .await
            .unwrap();

        // Both surviving steers confirm cleanly via userMessage.
        for (item_id, cmd) in [("u-s1", &steer1_cmd), ("u-s2", &steer2_cmd)] {
            runner
                .frame(Inbound::Notification {
                    method: "item/completed".into(),
                    params: json!({
                        "sessionId": "ses-1",
                        "item": {
                            "itemId": item_id,
                            "kind": "userMessage",
                            "turnId": "turn-steer-1",
                            "commandId": cmd,
                            "revision": 1,
                            "status": "completed",
                            "text": "ok"
                        }
                    }),
                })
                .await
                .unwrap();
        }

        let events = drain_events(&mut rx);
        let steered_count = events
            .iter()
            .filter(|ev| matches!(ev, AgentEvent::Steered { .. }))
            .count();
        assert_eq!(
            steered_count, 2,
            "both non-failing steers must emit Steered: {events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|ev| matches!(ev, AgentEvent::Error { .. }))
                .count(),
            2,
            "both failures must surface Error events: {events:?}"
        );
        assert!(runner.deliveries.is_empty());
        runner.host.shutdown(Duration::from_millis(100)).await;
    }
}
