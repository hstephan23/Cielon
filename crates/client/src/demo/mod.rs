mod fixtures;
mod png;
mod terminal;
mod transcripts;
mod visuals;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use chrono::Utc;
use tokio_util::sync::CancellationToken;
use cielon_doc::{
    MessagePart, MessageRole, MessageStatus, QueueDeliveryGate, SegmentWriter,
    SessionCommandPayload, SessionCommandStatus, SessionDoc, SessionMessageEntry,
};
use cielon_proto::{
    Chat, CloudScope, FolderEntry, FolderListing, ForkChatResult, ForkOrigin, ForkTarget,
    OrgPolicies, OrgShareRole, PresenceMember, PresenceState, RepoRef, Session, SessionComment,
    SessionHostKind, SessionStatus, ShareMember, ShareRole, ShareSummary, SubscriptionState,
};

use crate::catalog::{self, HarnessInfo, ModelInfo};
use crate::client::ClientInner;
use crate::config::{DemoOptions, StreamSpeed};
use crate::error::{ClientError, Result};
use crate::rpc::ProgressFn;
use crate::session::SessionCore;
use crate::{lock, now_ms};

use transcripts::Step;

const ADOPT_DELAY: Duration = Duration::from_millis(180);
const HEARTBEAT: Duration = Duration::from_secs(10);
const LEASE_MS: i64 = 60_000;

pub(crate) const DEMO_SHARED_CLOUD_DRIVER_ID: &str = "demo-shared-cloud-driver";
pub(crate) const DEMO_SHARED_LOCAL_VIEWER_ID: &str = "demo-shared-local-viewer";
const DEMO_ORG_CLOUD_DEVICE: &str = "org-cloud-acme-runner-01";
const DEMO_TEAMMATE_MAC_DEVICE: &str = "teammate-mac-studio";

#[derive(Default)]
struct DemoMultiplayerState {
    presence: HashMap<String, Vec<PresenceMember>>,
    comments: HashMap<String, Vec<SessionComment>>,
    next_seq: u64,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
}

struct Lease {
    lease_id: String,
    expires_at_ms: i64,
}

pub(crate) struct DemoHost {
    options: DemoOptions,
    client: Weak<ClientInner>,
    refs: Mutex<HashMap<String, Vec<RepoRef>>>,
    turns: Mutex<HashMap<String, (u64, CancellationToken)>>,
    turn_seq: AtomicU64,
    turn_gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    processed: Mutex<HashSet<String>>,
    leases: Mutex<HashMap<String, Lease>>,
    uploads: Mutex<HashMap<String, Arc<Vec<u8>>>>,
    rng: Mutex<Rng>,
    cancel: Mutex<Option<CancellationToken>>,
    terminals: terminal::DemoTerminals,
    forks: Mutex<HashMap<String, String>>,
    forked_entries: Mutex<HashMap<String, Vec<SessionMessageEntry>>>,
    multiplayer: Mutex<DemoMultiplayerState>,
}

fn doc_err(err: cielon_doc::DocError) -> ClientError {
    ClientError::Internal(err.to_string())
}

impl DemoHost {
    pub(crate) fn new(client: &Arc<ClientInner>, options: DemoOptions) -> Arc<Self> {
        Arc::new(Self {
            options,
            client: Arc::downgrade(client),
            refs: Mutex::new(HashMap::new()),
            turns: Mutex::new(HashMap::new()),
            turn_seq: AtomicU64::new(1),
            turn_gates: Mutex::new(HashMap::new()),
            processed: Mutex::new(HashSet::new()),
            leases: Mutex::new(HashMap::new()),
            uploads: Mutex::new(HashMap::new()),
            rng: Mutex::new(Rng(0x9e37_79b9_7f4a_7c15)),
            cancel: Mutex::new(None),
            terminals: terminal::DemoTerminals::default(),
            forks: Mutex::new(HashMap::new()),
            forked_entries: Mutex::new(HashMap::new()),
            multiplayer: Mutex::new(DemoMultiplayerState::default()),
        })
    }

    fn client(&self) -> Result<Arc<ClientInner>> {
        self.client.upgrade().ok_or(ClientError::Closed)
    }

    pub(crate) fn seed(&self, client: &Arc<ClientInner>) -> Result<()> {
        let seeded = client
            .workspace
            .mutate(|doc| {
                fixtures::seed(
                    doc,
                    self.options.fixture,
                    &client.config.device_id,
                    &client.config.device_name,
                )
            })
            .map_err(doc_err)?;
        for status in seeded.change_requests {
            client.workspace.put_change_request(status);
        }
        self.beat_presence(client);
        self.seed_multiplayer(client);
        Ok(())
    }

    fn beat_presence(&self, client: &ClientInner) {
        let now = now_ms();
        for device in fixtures::ONLINE {
            client.workspace.set_presence(device, now);
        }
    }

    pub(crate) fn start(self: &Arc<Self>, client: &Arc<ClientInner>, cancel: CancellationToken) {
        *lock(&self.cancel) = Some(cancel.clone());
        let host = Arc::downgrade(self);
        let weak = Arc::downgrade(client);
        crate::runtime::shared().spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(HEARTBEAT) => {}
                }
                let (Some(host), Some(client)) = (host.upgrade(), weak.upgrade()) else {
                    return;
                };
                host.beat_presence(&client);
                let (state, _) = client.workspace.state();
                let live: Vec<Session> = state
                    .sessions
                    .iter()
                    .filter(|s| {
                        matches!(
                            s.status,
                            SessionStatus::Working | SessionStatus::AwaitingInput
                        ) || s.waiting.is_some()
                    })
                    .cloned()
                    .collect();
                if !live.is_empty() {
                    let _ = client.registry_write(|doc| {
                        for mut session in live {
                            session.updated_at = Utc::now();
                            doc.upsert_session(&session)?;
                        }
                        Ok(())
                    });
                } else {
                    client.recompute_workspace();
                }
            }
        });
    }

    pub(crate) fn stop(&self) {
        for (_, (_, token)) in lock(&self.turns).drain() {
            token.cancel();
        }
    }

    fn cancel_token(&self) -> CancellationToken {
        lock(&self.cancel).clone().unwrap_or_default()
    }

    fn host_of(&self, client: &ClientInner, chat_id: &str) -> String {
        client
            .resolve_chat_meta(chat_id)
            .map(|c| c.device_id)
            .unwrap_or_else(|| fixtures::MAC.to_owned())
    }

    fn host_online(&self, client: &ClientInner, device_id: &str) -> bool {
        device_id == DEMO_ORG_CLOUD_DEVICE
            || device_id == DEMO_TEAMMATE_MAC_DEVICE
            || crate::workspace::device_online(
                device_id,
                &client.workspace.presence(),
                &client.config.device_id,
                now_ms(),
            )
    }

    pub(crate) fn session_doc(&self, chat_id: &str) -> Result<SessionDoc> {
        let client = self.client()?;
        let doc = SessionDoc::init(chat_id).map_err(doc_err)?;
        let host = self.host_of(&client, chat_id);
        let chat = client.workspace.chat(chat_id);
        let last = chat
            .as_ref()
            .and_then(|c| c.last_message_at)
            .map_or_else(now_ms, |t| t.timestamp_millis());
        let forked = lock(&self.forked_entries).get(chat_id).cloned();
        let fork_of = lock(&self.forks).get(chat_id).cloned();
        let entries = if let Some(entries) = forked {
            entries
        } else if matches!(
            chat_id,
            DEMO_SHARED_CLOUD_DRIVER_ID | DEMO_SHARED_LOCAL_VIEWER_ID
        ) {
            demo_shared_entries(chat_id, &host, last)
        } else {
            match (chat_id, self.options.transcript_scale.turns()) {
                _ if fork_of.is_some() => {
                    let source = fork_of.unwrap_or_default();
                    let mut entries = if matches!(
                        source.as_str(),
                        DEMO_SHARED_CLOUD_DRIVER_ID | DEMO_SHARED_LOCAL_VIEWER_ID
                    ) {
                        demo_shared_entries(&source, &host, last)
                    } else {
                        transcripts::fixture(&source, &host, last)
                    };
                    while entries.last().is_some_and(|e| {
                        e.role != MessageRole::Assistant || e.status != Some(MessageStatus::Complete)
                    }) {
                        entries.pop();
                    }
                    entries
                }
                ("chat-veil", Some(turns)) => {
                    transcripts::synthetic(turns, &host, now_ms() - turns as i64 * 60_000)
                }
                _ => transcripts::fixture(chat_id, &host, last),
            }
        };
        for entry in &entries {
            doc.push_message(entry).map_err(doc_err)?;
        }
        Ok(doc)
    }

    pub(crate) fn session_opened(self: &Arc<Self>, core: &Arc<SessionCore>) {
        let snapshot = core.snapshot();
        let Some(last) = snapshot
            .entries
            .get(..snapshot.transcript_len)
            .and_then(|e| e.last())
        else {
            return;
        };
        if !last.is_streaming() || lock(&self.turns).contains_key(&core.chat_id) {
            return;
        }
        let steps = vec![Step::Text(transcripts::VEIL_LIVE_REST.to_owned())];
        let written = last.message.parts.clone();
        let index = core
            .doc()
            .doc()
            .get_list("messages")
            .len()
            .saturating_sub(1);
        self.spawn_turn(core.chat_id.clone(), None, steps, Some((index, written)));
    }

    pub(crate) fn on_command(self: &Arc<Self>, chat_id: &str) {
        let host = self.clone();
        let chat_id = chat_id.to_owned();
        let cancel = self.cancel_token();
        crate::runtime::shared().spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(ADOPT_DELAY) => {}
            }
            host.drain(&chat_id);
        });
    }

    pub(crate) fn network_recovered(self: &Arc<Self>) {
        let Ok(client) = self.client() else { return };
        let (state, _) = client.workspace.state();
        for chat in &state.chats {
            if client.session_core(&chat.id).is_some() {
                self.on_command(&chat.id);
            }
        }
    }

    fn drain(self: &Arc<Self>, chat_id: &str) {
        let Ok(client) = self.client() else { return };
        if !client.network_online() {
            return;
        }
        let host = self.host_of(&client, chat_id);
        if !self.host_online(&client, &host) {
            return;
        }
        let Some(core) = client.session_core(chat_id) else {
            return;
        };
        let commands = core.doc().read_commands().unwrap_or_default();
        for command in commands {
            if command.status != SessionCommandStatus::Pending
                || !lock(&self.processed).insert(command.id.clone())
            {
                continue;
            }
            let _ = core.write(|doc| {
                doc.set_command_status(&command.id, SessionCommandStatus::Applied, None)
            });
            match command.payload {
                SessionCommandPayload::Run {
                    request,
                    message_id,
                } if request.prompt.contains("pending://") => {
                    let this = self.clone();
                    let chat = chat_id.to_owned();
                    let issued_by = command.issued_by.clone();
                    let core = core.clone();
                    crate::runtime::shared().spawn(async move {
                        const STEPS: u32 = 24;
                        for i in 1..=STEPS {
                            core.set_transfer_progress(Some(i as f64 / STEPS as f64));
                            tokio::time::sleep(Duration::from_millis(110)).await;
                        }
                        core.set_transfer_progress(None);
                        let Ok(client) = this.client() else { return };
                        let host = this.host_of(&client, &chat);
                        let prompt = this.adopt_attachments(&client, &host, &request.prompt);
                        let steps = this.reply_for(&prompt);
                        this.spawn_turn(chat, Some((message_id, prompt, issued_by)), steps, None);
                    });
                }
                SessionCommandPayload::Run {
                    request,
                    message_id,
                } => {
                    let prompt = self.adopt_attachments(&client, &host, &request.prompt);
                    let steps = self.reply_for(&prompt);
                    self.spawn_turn(
                        chat_id.to_owned(),
                        Some((message_id, prompt, command.issued_by.clone())),
                        steps,
                        None,
                    );
                }
                SessionCommandPayload::Steer { prompt, message_id } => {
                    let prompt = self.adopt_attachments(&client, &host, &prompt);
                    let steps = self.reply_for(&prompt);
                    let id = message_id.unwrap_or_else(crate::new_id);
                    self.spawn_turn(
                        chat_id.to_owned(),
                        Some((id, prompt, command.issued_by.clone())),
                        steps,
                        None,
                    );
                }
                SessionCommandPayload::PostMessage {
                    text, message_id, ..
                } => {
                    let body = self.adopt_attachments(&client, &host, &text);
                    let issued_by = command.issued_by.clone();
                    let issued_at = command.issued_at;
                    let _ = core.write(|doc| {
                        doc.write_human_message_with_author(
                            &message_id,
                            &issued_by,
                            &body,
                            issued_at,
                            None,
                            None,
                        )
                    });
                }
                SessionCommandPayload::Interrupt {} => {
                    if let Some((_, token)) = lock(&self.turns).remove(chat_id) {
                        token.cancel();
                    } else {
                        self.set_status(&client, chat_id, SessionStatus::Idle, None);
                    }
                }
                SessionCommandPayload::RespondInput {
                    request_id,
                    answers,
                } => {
                    let _ = core.write(|doc| doc.resolve_input(&request_id, &answers));
                    if answers.is_empty() {
                        self.set_status(&client, chat_id, SessionStatus::Idle, None);
                    } else {
                        let labels: Vec<String> =
                            answers.into_iter().flat_map(|a| a.labels).collect();
                        self.spawn_turn(
                            chat_id.to_owned(),
                            None,
                            transcripts::answered(&labels),
                            None,
                        );
                    }
                }
            }
        }
        if !lock(&self.turns).contains_key(chat_id) {
            self.drain_queue(chat_id);
        }
    }

    fn reply_for(&self, prompt: &str) -> Vec<Step> {
        if prompt.contains("?ask") {
            transcripts::asking()
        } else {
            transcripts::reply(prompt, self.options.long_reply)
        }
    }

    fn adopt_attachments(&self, client: &ClientInner, host: &str, prompt: &str) -> String {
        let mut out = prompt.to_owned();
        for line in prompt.lines() {
            let Some(reference) = line.trim().strip_prefix("- ") else {
                continue;
            };
            let Some((upload_id, name)) = crate::attachments::parse_pending_ref(reference) else {
                continue;
            };
            let path = format!("/Users/dev/.cielon/uploads/{upload_id}-{name}");
            if let Some(bytes) = client.attachment_cache.get(host, reference) {
                lock(&self.uploads).insert(path.clone(), bytes.clone());
                client.attachment_cache.put(host, &path, bytes);
            }
            out = out.replace(reference, &path);
        }
        out
    }

    fn drain_queue(self: &Arc<Self>, chat_id: &str) {
        let Ok(client) = self.client() else { return };
        let Some(core) = client.session_core(chat_id) else {
            return;
        };
        let Ok(Some(item)) = core.write(|doc| doc.take_queue_head()) else {
            return;
        };
        let host = self.host_of(&client, chat_id);
        let text = if item.attachments.is_empty()
            || item.text.contains(crate::attachments::ATTACHMENT_MARKER)
        {
            item.text.clone()
        } else {
            crate::attachments::with_attachments(&item.text, &item.attachments)
        };
        let prompt = self.adopt_attachments(&client, &host, &text);
        let steps = self.reply_for(&prompt);
        self.spawn_turn(
            chat_id.to_owned(),
            Some((item.id, prompt, item.issued_by)),
            steps,
            None,
        );
    }

    fn set_status(
        &self,
        client: &Arc<ClientInner>,
        chat_id: &str,
        status: SessionStatus,
        completed: Option<&str>,
    ) {
        let host = self.host_of(client, chat_id);
        let now = Utc::now();
        let started = client
            .workspace
            .state()
            .0
            .sessions
            .iter()
            .find(|s| s.chat_id == chat_id)
            .and_then(|s| s.started_at);
        let _ = client.registry_write(|doc| {
            doc.upsert_session(&Session {
                last_completed_turn: completed.map(str::to_owned),
                last_turn_outcome: None,
                terminal_activity: None,
                running_subagents: 0,
                background_tasks: Vec::new(),
                chat_id: chat_id.to_owned(),
                device_id: host,
                status,
                started_at: match status {
                    SessionStatus::Working => Some(now),
                    SessionStatus::AwaitingInput => started.or(Some(now)),
                    _ => None,
                },
                updated_at: now,
                waiting: None,
                blocked_on_wait: false,
            })
        });
    }

    fn cadence(&self, reasoning: bool) -> Duration {
        let ms = match self.options.stream_speed {
            StreamSpeed::Fast => 4,
            StreamSpeed::Realistic => lock(&self.rng).range(30, 140),
        };
        Duration::from_millis(if reasoning { ms / 3 + 1 } else { ms })
    }

    fn spawn_turn(
        self: &Arc<Self>,
        chat_id: String,
        user: Option<(String, String, String)>,
        steps: Vec<Step>,
        resume: Option<(usize, Vec<MessagePart>)>,
    ) {
        let root = self.cancel_token();
        if root.is_cancelled() {
            return;
        }
        let token = root.child_token();
        let turn_id = self.turn_seq.fetch_add(1, Ordering::Relaxed);
        if let Some((_, previous)) =
            lock(&self.turns).insert(chat_id.clone(), (turn_id, token.clone()))
        {
            previous.cancel();
        }
        let gate = lock(&self.turn_gates)
            .entry(chat_id.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let host = self.clone();
        crate::runtime::shared().spawn(async move {
            let _serial = gate.lock().await;
            if !token.is_cancelled() {
                host.run_turn(&chat_id, turn_id, user, steps, resume, token)
                    .await;
            }
            let idle = {
                let mut turns = lock(&host.turns);
                if turns.get(&chat_id).is_some_and(|(id, _)| *id == turn_id) {
                    turns.remove(&chat_id);
                }
                !turns.contains_key(&chat_id)
            };
            if idle && !root.is_cancelled() {
                host.drain_queue(&chat_id);
            }
        });
    }

    fn is_current_turn(&self, chat_id: &str, turn_id: u64) -> bool {
        lock(&self.turns)
            .get(chat_id)
            .is_none_or(|(id, _)| *id == turn_id)
    }

    async fn run_turn(
        self: &Arc<Self>,
        chat_id: &str,
        turn_id: u64,
        user: Option<(String, String, String)>,
        steps: Vec<Step>,
        resume: Option<(usize, Vec<MessagePart>)>,
        token: CancellationToken,
    ) {
        let Ok(client) = self.client() else { return };
        let Some(core) = client.session_core(chat_id) else {
            return;
        };
        let host = self.host_of(&client, chat_id);
        let now = now_ms();

        if let Some((message_id, prompt, author)) = &user {
            let adopted = core
                .snapshot()
                .entry(message_id)
                .is_some_and(|e| e.echo.is_none());
            if !adopted {
                let entry = transcripts::entry(
                    message_id,
                    MessageRole::User,
                    author,
                    now,
                    vec![transcripts::text("t0", prompt)],
                );
                let _ = core.write(|doc| doc.push_message(&entry));
            }
            let preview = crate::attachments::parse_user_message(prompt).text;
            let untitled = client
                .workspace
                .chat(chat_id)
                .is_some_and(|c| c.title.is_none());
            let _ = client.registry_write(|doc| {
                doc.set_chat_last_message(
                    chat_id,
                    &cielon_proto::view::single_line(&preview),
                    Utc::now(),
                )?;
                if untitled {
                    let title: String = cielon_proto::view::single_line(&preview)
                        .chars()
                        .take(48)
                        .collect();
                    doc.rename_chat(chat_id, if title.is_empty() { "Image" } else { &title })?;
                }
                Ok(())
            });
        }
        self.set_status(&client, chat_id, SessionStatus::Working, None);

        let (entry_id, (mut index, mut written)) = match resume {
            Some(state) => {
                let snapshot = core.snapshot();
                let id = snapshot.entries[..snapshot.transcript_len]
                    .last()
                    .map(|e| e.id.clone())
                    .unwrap_or_default();
                (id, state)
            }
            None => {
                let entry_id = crate::new_id();
                match core.write(|doc| {
                    Ok(SegmentWriter::begin(doc, &entry_id, &host, now_ms())?.into_state())
                }) {
                    Ok(state) => (entry_id, state),
                    Err(_) => return,
                }
            }
        };
        let mut parts = written.clone();

        let sync = |parts: &[MessagePart], written: &mut Vec<MessagePart>, index: &mut usize| {
            let taken = std::mem::take(written);
            let at = *index;
            match core.write(|doc| {
                let mut writer = SegmentWriter::resume(doc, at, taken);
                writer.sync(parts)?;
                Ok(writer.into_state())
            }) {
                Ok((i, w)) => {
                    *index = i;
                    *written = w;
                }
                Err(err) => tracing::warn!(error = %err, "demo stream write failed"),
            }
        };

        let mut awaiting = false;
        let mut aborted = false;
        'steps: for step in steps {
            match step {
                Step::Reasoning(body) | Step::Text(body) if body.is_empty() => {}
                Step::Reasoning(body) => {
                    parts.push(MessagePart::Reasoning {
                        id: format!("r{}", parts.len()),
                        text: String::new(),
                    });
                    for word in words(&body) {
                        if token.is_cancelled() {
                            aborted = true;
                            break 'steps;
                        }
                        if let Some(MessagePart::Reasoning { text, .. }) = parts.last_mut() {
                            text.push_str(word);
                        }
                        sync(&parts, &mut written, &mut index);
                        tokio::time::sleep(self.cadence(true)).await;
                    }
                }
                Step::Text(body) => {
                    let continuing = matches!(parts.last(), Some(MessagePart::Text { .. }));
                    if !continuing {
                        parts.push(MessagePart::Text {
                            id: format!("t{}", parts.len()),
                            text: String::new(),
                        });
                    }
                    for word in words(&body) {
                        if token.is_cancelled() {
                            aborted = true;
                            break 'steps;
                        }
                        if let Some(MessagePart::Text { text, .. }) = parts.last_mut() {
                            text.push_str(word);
                        }
                        sync(&parts, &mut written, &mut index);
                        tokio::time::sleep(self.cadence(false)).await;
                    }
                }
                Step::Tool {
                    call,
                    output,
                    is_error,
                    run_ms,
                } => {
                    let mut part = transcripts::tool(
                        &format!("k{}", parts.len()),
                        call,
                        is_error,
                        output.as_deref(),
                    );
                    if let MessagePart::Tool { resolved, .. } = &mut part {
                        *resolved = false;
                    }
                    parts.push(part);
                    sync(&parts, &mut written, &mut index);
                    let wait = match self.options.stream_speed {
                        StreamSpeed::Fast => run_ms / 20,
                        StreamSpeed::Realistic => run_ms,
                    };
                    tokio::select! {
                        _ = token.cancelled() => { aborted = true; break 'steps; }
                        _ = tokio::time::sleep(Duration::from_millis(wait)) => {}
                    }
                    if let Some(MessagePart::Tool { resolved, .. }) = parts.last_mut() {
                        *resolved = true;
                    }
                    sync(&parts, &mut written, &mut index);
                }
                Step::Question(questions) => {
                    let request_id = crate::new_id();
                    parts.push(MessagePart::Input {
                        id: request_id.clone(),
                        request_id,
                        questions,
                        resolved: false,
                        answers: None,
                    });
                    sync(&parts, &mut written, &mut index);
                    awaiting = true;
                }
            }
        }

        let status = if aborted {
            MessageStatus::Aborted
        } else {
            MessageStatus::Complete
        };
        let final_parts = parts.clone();
        let _ = core
            .write(|doc| SegmentWriter::resume(doc, index, written).finish(&final_parts, status));
        let preview = parts
            .iter()
            .rev()
            .find_map(|p| match p {
                MessagePart::Text { text, .. } if !text.trim().is_empty() => Some(text.clone()),
                _ => None,
            })
            .map(|t| {
                cielon_proto::view::single_line(
                    t.lines().find(|l| !l.trim().is_empty()).unwrap_or(""),
                )
            })
            .unwrap_or_default();
        let viewing = core.snapshot().revision > 0 && self.is_viewing(&core);
        let _ = client.registry_write(|doc| {
            if !preview.is_empty() {
                doc.set_chat_last_message(chat_id, &preview, Utc::now())?;
            }
            if viewing {
                doc.set_chat_seen(chat_id, Utc::now() + chrono::Duration::milliseconds(1))?;
            }
            Ok(())
        });
        if !self.is_current_turn(chat_id, turn_id) {
            return;
        }
        let status = if awaiting {
            SessionStatus::AwaitingInput
        } else {
            SessionStatus::Idle
        };
        self.set_status(
            &client,
            chat_id,
            status,
            (!aborted && !awaiting).then_some(entry_id.as_str()),
        );
    }

    fn is_viewing(&self, core: &SessionCore) -> bool {
        core.view_attached()
    }

    pub(crate) async fn host_rpc(
        self: &Arc<Self>,
        device_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        use cielon_rpc::methods as m;
        let client = self.client()?;
        if !client.network_online() || !self.host_online(&client, device_id) {
            return Err(ClientError::HostUnavailable(device_id.to_owned()));
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if let Some(reply) = self.companion_rpc(&client, method, &params)? {
            return Ok(reply);
        }
        let chat_id = params["chatId"].as_str().unwrap_or_default().to_owned();
        let id = params["id"].as_str().unwrap_or_default().to_owned();
        let core = client
            .session_core(&chat_id)
            .ok_or_else(|| ClientError::NotFound(chat_id.clone()))?;
        let row = core
            .doc()
            .read_queue()
            .unwrap_or_default()
            .into_iter()
            .find(|q| q.id == id);
        let now = now_ms();
        let reply = match method {
            m::BEGIN_QUEUED_MESSAGE_EDIT => match row {
                None => serde_json::json!({ "outcome": "missing" }),
                Some(row) if row.delivery_gate.is_some() => {
                    serde_json::json!({ "outcome": "locked" })
                }
                Some(row) => {
                    let lease_id = crate::new_id();
                    let hash = text_hash(&row.text);
                    let gate = QueueDeliveryGate::Editing {
                        lease_id: lease_id.clone(),
                        owner_device_id: params["editorDeviceId"]
                            .as_str()
                            .unwrap_or_default()
                            .into(),
                        owner_instance_id: params["editorInstanceId"]
                            .as_str()
                            .unwrap_or_default()
                            .into(),
                        acquired_at_ms: now,
                        expires_at_ms: now + LEASE_MS,
                        base_text_hash: hash.clone(),
                    };
                    core.write(|doc| doc.set_queued_delivery_gate(&id, Some(&gate)))?;
                    lock(&self.leases).insert(
                        id.clone(),
                        Lease {
                            lease_id: lease_id.clone(),
                            expires_at_ms: now + LEASE_MS,
                        },
                    );
                    serde_json::json!({
                        "outcome": "acquired",
                        "leaseId": lease_id,
                        "text": row.text,
                        "baseTextHash": hash,
                        "expiresAtMs": now + LEASE_MS,
                    })
                }
            },
            m::RENEW_QUEUED_MESSAGE_EDIT => {
                let mut leases = lock(&self.leases);
                match leases.get_mut(&id) {
                    Some(lease) if Some(lease.lease_id.as_str()) == params["leaseId"].as_str() => {
                        lease.expires_at_ms = now + LEASE_MS;
                        serde_json::json!({ "outcome": "renewed" })
                    }
                    _ => serde_json::json!({ "outcome": "lost" }),
                }
            }
            m::FINISH_QUEUED_MESSAGE_EDIT => {
                let held = lock(&self.leases)
                    .get(&id)
                    .is_some_and(|l| Some(l.lease_id.as_str()) == params["leaseId"].as_str());
                match (row, held) {
                    (None, _) => serde_json::json!({ "outcome": "missing" }),
                    (Some(_), false) => serde_json::json!({ "outcome": "lost" }),
                    (Some(row), true)
                        if params["expectedTextHash"].as_str()
                            != Some(text_hash(&row.text).as_str()) =>
                    {
                        serde_json::json!({ "outcome": "conflict", "currentText": row.text })
                    }
                    (Some(_), true) => {
                        lock(&self.leases).remove(&id);
                        let outcome = match params["action"].as_str() {
                            Some("commit") => {
                                let text = params["text"].as_str().unwrap_or_default().to_owned();
                                core.write(|doc| doc.finish_queued_edit(&id, Some(&text), now))?;
                                "committed"
                            }
                            Some("discard") => {
                                core.write(|doc| doc.remove_queued(&id))?;
                                "discarded"
                            }
                            Some("cancel") => {
                                core.write(|doc| doc.finish_queued_edit(&id, None, now))?;
                                "cancelled"
                            }
                            _ => {
                                core.write(|doc| doc.finish_queued_edit(&id, None, now))?;
                                "released"
                            }
                        };
                        if !lock(&self.turns).contains_key(&chat_id) {
                            self.drain_queue(&chat_id);
                        }
                        serde_json::json!({ "outcome": outcome })
                    }
                }
            }
            m::SEND_QUEUED_MESSAGE_NOW | m::STEER_QUEUED_MESSAGE_NOW => {
                let taken = core.write(|doc| doc.take_queued(&id))?;
                match taken {
                    Some(item) => {
                        let host = self.host_of(&client, &chat_id);
                        let text = if item.attachments.is_empty() {
                            item.text.clone()
                        } else {
                            crate::attachments::with_attachments(&item.text, &item.attachments)
                        };
                        let prompt = self.adopt_attachments(&client, &host, &text);
                        let steps = self.reply_for(&prompt);
                        self.spawn_turn(
                            chat_id.clone(),
                            Some((item.id, prompt, item.issued_by)),
                            steps,
                            None,
                        );
                        serde_json::json!({ "sent": true })
                    }
                    None => serde_json::json!({ "sent": false }),
                }
            }
            m::REMOVE_QUEUED_MESSAGE => {
                let removed = core.write(|doc| doc.remove_queued(&id))?;
                serde_json::json!({ "removed": removed })
            }
            other => return Err(ClientError::Unsupported(other.to_owned())),
        };
        Ok(reply)
    }

    fn companion_rpc(
        self: &Arc<Self>,
        client: &Arc<ClientInner>,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>> {
        use cielon_rpc::methods as m;
        let terminal = || params["terminalId"].as_str().unwrap_or_default().to_owned();
        let ok = serde_json::json!({ "ok": true });
        Ok(Some(match method {
            m::OPEN_TERMINAL => {
                let chat_id = params["chatId"].as_str().unwrap_or_default();
                let cwd = client
                    .workspace
                    .chat(chat_id)
                    .and_then(|c| c.cwd)
                    .unwrap_or_else(|| "/Users/dev".into());
                self.terminals.open(&cwd)
            }
            m::WRITE_TERMINAL => {
                let data = params["data"].as_str().unwrap_or_default();
                let bytes =
                    crate::live::b64::decode(data).unwrap_or_else(|| data.as_bytes().to_vec());
                self.terminals.write(&terminal(), &bytes)?;
                ok
            }
            m::RESIZE_TERMINAL => ok,
            m::CLOSE_TERMINAL => {
                self.terminals.close(&terminal());
                ok
            }
            m::FETCH_TOOL_BLOB => {
                let blob = params["blobRef"].as_str().unwrap_or_default();
                let doc_id = blob.split_once('/').map_or(blob, |(_, doc)| doc);
                let host = self.host_of(client, "chat-veil");
                let entries = transcripts::subagent_transcript(doc_id, &host, now_ms(), None)
                    .ok_or_else(|| ClientError::HostError("FetchToolBlob: no such blob".into()))?;
                serde_json::json!({ "text": serde_json::to_string(&entries).unwrap_or_default() })
            }
            m::FORK_SIDE_CHAT => {
                let source_id = params["sourceChatId"].as_str().unwrap_or_default();
                let chat_id = params["chatId"].as_str().unwrap_or_default().to_owned();
                let parent = params["parentChatId"]
                    .as_str()
                    .unwrap_or(source_id)
                    .to_owned();
                let mut chat = client
                    .workspace
                    .chat(source_id)
                    .ok_or_else(|| ClientError::HostError("Source chat no longer exists".into()))?;
                lock(&self.forks).insert(chat_id.clone(), source_id.to_owned());
                chat.title = chat.title.map(|t| format!("Fork of {t}"));
                chat.id = chat_id;
                chat.parent_chat_id = Some(parent);
                chat.created_at = Utc::now();
                chat.last_message_at = Some(Utc::now());
                chat.last_seen_at = Some(Utc::now());
                client
                    .registry_write(|doc| doc.upsert_chat(&chat))
                    .map_err(|e| ClientError::Internal(e.to_string()))?;
                serde_json::to_value(&chat).unwrap_or_default()
            }
            m::STOP_WAITING => {
                let chat_id = params["chatId"].as_str().unwrap_or_default();
                let session = client
                    .workspace
                    .state()
                    .0
                    .sessions
                    .iter()
                    .find(|s| s.chat_id == chat_id && s.waiting.is_some())
                    .cloned();
                let stopped = session.is_some();
                if let Some(mut session) = session {
                    session.waiting = None;
                    session.updated_at = Utc::now();
                    client
                        .registry_write(|doc| doc.upsert_session(&session))
                        .map_err(|e| ClientError::Internal(e.to_string()))?;
                }
                serde_json::json!({ "stopped": stopped })
            }
            _ => return Ok(None),
        }))
    }

    pub(crate) async fn host_subscribe(
        self: &Arc<Self>,
        device_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<crate::host_stream::HostStream> {
        use cielon_rpc::methods as m;
        let client = self.client()?;
        if !client.network_online() || !self.host_online(&client, device_id) {
            return Err(ClientError::HostUnavailable(device_id.to_owned()));
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        match method {
            m::SUBSCRIBE_TERMINAL => {
                let id = params["terminalId"].as_str().unwrap_or_default();
                let after = params["afterSeq"].as_u64().unwrap_or(0);
                Ok(crate::host_stream::HostStream::Local(
                    self.terminals.subscribe(id, after)?,
                ))
            }
            m::WATCH_DOC_MESSAGES => {
                let doc_id = params["chatId"].as_str().unwrap_or_default().to_owned();
                let host = self.host_of(&client, "chat-veil");
                let running = transcripts::VEIL_AGENTS
                    .iter()
                    .any(|(id, running)| *running && doc_id.ends_with(id));
                let steps = transcripts::subagent_steps(&doc_id);
                if steps == 0 {
                    return Err(ClientError::HostError(
                        "WatchDocMessages: no such doc".into(),
                    ));
                }
                let (tx, rx) = tokio::sync::mpsc::channel(16);
                let cancel = self.cancel_token();
                let started = now_ms();
                crate::runtime::shared().spawn(async move {
                    let mut step = if running {
                        steps.saturating_sub(2).max(1)
                    } else {
                        steps
                    };
                    loop {
                        let entries = transcripts::subagent_transcript(
                            &doc_id,
                            &host,
                            started,
                            running.then_some(step),
                        )
                        .unwrap_or_default();
                        let frame = serde_json::json!({ "reset": entries });
                        if tx.send(frame).await.is_err() || !running || step >= steps {
                            tokio::select! {
                                _ = cancel.cancelled() => return,
                                _ = tx.closed() => return,
                            }
                        }
                        tokio::select! {
                            _ = cancel.cancelled() => return,
                            _ = tokio::time::sleep(Duration::from_millis(2400)) => {}
                        }
                        step += 1;
                    }
                });
                Ok(crate::host_stream::HostStream::Local(rx))
            }
            other => Err(ClientError::Unsupported(other.to_owned())),
        }
    }

    pub(crate) async fn list_harnesses(&self, _device_id: &str) -> Vec<HarnessInfo> {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut list = catalog::fallback_harnesses();
        for harness in &mut list {
            harness.supports_steering = Some(true);
            harness.steering_mode = Some("step-boundary".into());
            harness.enabled = Some(true);
        }
        list.push(HarnessInfo {
            id: "opencode".into(),
            label: "OpenCode".into(),
            supports_steering: Some(false),
            steering_mode: Some("turn-boundary".into()),
            reasoning_levels: Vec::new(),
            installed: true,
            enabled: Some(true),
        });
        list
    }

    pub(crate) async fn list_models(&self, harness: &str) -> Vec<ModelInfo> {
        tokio::time::sleep(Duration::from_millis(100)).await;
        catalog::fallback_models(harness)
    }

    fn seeded_refs(path: &str) -> Vec<RepoRef> {
        let r = |name: &str, current: bool, worktree: Option<&str>| RepoRef {
            name: name.into(),
            current,
            worktree_path: worktree.map(str::to_owned),
        };
        if path.contains("cielon") || path.contains("zeron") {
            vec![
                r("main", true, None),
                r(
                    "veil-fade",
                    false,
                    Some("/Users/dev/.cielon/worktrees/cielon-veil-fade"),
                ),
                r("feature/diff-pane", false, None),
                r("fix/tool-colors", false, None),
            ]
        } else {
            vec![r("main", true, None), r("staging", false, None)]
        }
    }

    pub(crate) async fn list_refs(&self, path: &str) -> Result<Vec<RepoRef>> {
        tokio::time::sleep(Duration::from_millis(120)).await;
        Ok(lock(&self.refs)
            .entry(path.to_owned())
            .or_insert_with(|| Self::seeded_refs(path))
            .clone())
    }

    pub(crate) async fn switch_ref(&self, path: &str, name: &str) -> Result<()> {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut refs = lock(&self.refs);
        let list = refs
            .entry(path.to_owned())
            .or_insert_with(|| Self::seeded_refs(path));
        if !list.iter().any(|r| r.name == name) {
            return Err(ClientError::NotFound(name.to_owned()));
        }
        for r in list.iter_mut() {
            r.current = r.name == name;
        }
        Ok(())
    }

    pub(crate) async fn create_worktree(&self, path: &str, base: &str) -> Result<String> {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let folder = path.rsplit('/').next().unwrap_or("repo");
        let worktree = format!(
            "/Users/dev/.cielon/worktrees/{folder}-{}",
            base.replace('/', "-")
        );
        let mut refs = lock(&self.refs);
        let list = refs
            .entry(path.to_owned())
            .or_insert_with(|| Self::seeded_refs(path));
        if let Some(r) = list
            .iter_mut()
            .find(|r| r.name == base && r.worktree_path.is_none())
        {
            r.worktree_path = Some(worktree.clone());
        }
        Ok(worktree)
    }

    pub(crate) async fn list_folders(
        &self,
        device_id: &str,
        path: Option<String>,
    ) -> Result<FolderListing> {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let home = if device_id == fixtures::VPS {
            "/srv"
        } else {
            "/Users/dev"
        };
        let path = path.unwrap_or_else(|| home.to_owned());
        let names: &[&str] = match path.as_str() {
            "/Users/dev" => &[
                "Documents",
                "Downloads",
                "Projects",
                "scratch",
                "cielon",
                "cielon-ios",
            ],
            "/Users/dev/Documents" => &["notes", "specs"],
            "/Users/dev/Projects" => &["blog", "dotfiles", "playground", "cielon"],
            "/Users/dev/Projects/cielon" => &["apps", "crates", "docs", "edge"],
            "/Users/dev/Projects/blog" => &["content", "public"],
            "/srv" => &["backups", "deploys"],
            "/srv/deploys" => &["edge", "landing"],
            _ => &[],
        };
        const REPOS: &[&str] = &[
            "cielon",
            "cielon-ios",
            "dotfiles",
            "blog",
            "playground",
            "edge",
            "landing",
        ];
        Ok(FolderListing {
            path,
            entries: names
                .iter()
                .map(|name| FolderEntry {
                    name: (*name).into(),
                    is_dir: true,
                    is_repo: REPOS.contains(name),
                })
                .collect(),
            truncated: false,
        })
    }

    pub(crate) async fn upload(
        &self,
        client: &Arc<ClientInner>,
        device_id: &str,
        name: &str,
        data: Vec<u8>,
        progress: Option<ProgressFn>,
    ) -> Result<String> {
        for step in 1..=4 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            if let Some(progress) = &progress {
                progress(step as f64 / 4.0);
            }
        }
        let path = format!("/Users/dev/.cielon/uploads/{}-{name}", &crate::new_id()[..8]);
        let bytes = Arc::new(data);
        lock(&self.uploads).insert(path.clone(), bytes.clone());
        client.attachment_cache.put(device_id, &path, bytes);
        Ok(path)
    }

    pub(crate) fn read_attachment(&self, path: &str) -> Result<Arc<Vec<u8>>> {
        if let Some(bytes) = lock(&self.uploads).get(path) {
            return Ok(bytes.clone());
        }
        if let Some(bytes) = visuals::read(path) {
            return Ok(Arc::new(bytes));
        }
        transcripts::DEMO_IMAGES
            .iter()
            .find(|(p, ..)| *p == path)
            .map(|(_, w, h, seed)| Arc::new(png::gradient(*w, *h, *seed)))
            .ok_or_else(|| ClientError::NotFound(path.to_owned()))
    }

    fn seed_multiplayer(&self, client: &ClientInner) {
        let now = now_ms();
        let user_id = client.credentials.user_id().to_owned();
        let org_id = client.credentials.org_id().to_owned();
        let device_id = client.config.device_id.clone();

        let cloud_driver_share = ShareSummary {
            chat_id: DEMO_SHARED_CLOUD_DRIVER_ID.to_owned(),
            root_chat_id: DEMO_SHARED_CLOUD_DRIVER_ID.to_owned(),
            org_id: org_id.clone(),
            owner_user_id: "user-maya".to_owned(),
            host_device_id: DEMO_ORG_CLOUD_DEVICE.to_owned(),
            host_kind: SessionHostKind::OrgCloud,
            space_id: None,
            repo_id: Some("acme/cielon-api".to_owned()),
            github_repo: Some("acme/cielon-api".to_owned()),
            branch: Some("feat/org-cloud-auth".to_owned()),
            title: "Org Cloud: Auth middleware rollout".to_owned(),
            org_role: OrgShareRole::Driver,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: false,
            frozen: false,
            archived: false,
            acl_version: 2,
            updated_at: now - 45_000,
            role: ShareRole::Driver,
            members: vec![
                ShareMember {
                    user_id: "user-maya".to_owned(),
                    role: ShareRole::Owner,
                    invited_by: "user-maya".to_owned(),
                    created_at: now - 3_600_000,
                },
                ShareMember {
                    user_id: user_id.clone(),
                    role: ShareRole::Driver,
                    invited_by: "user-maya".to_owned(),
                    created_at: now - 1_800_000,
                },
            ],
            supports_control_grants: true,
            owner_driven_reason: None,
        };

        let local_viewer_share = ShareSummary {
            chat_id: DEMO_SHARED_LOCAL_VIEWER_ID.to_owned(),
            root_chat_id: DEMO_SHARED_LOCAL_VIEWER_ID.to_owned(),
            org_id,
            owner_user_id: "user-maya".to_owned(),
            host_device_id: DEMO_TEAMMATE_MAC_DEVICE.to_owned(),
            host_kind: SessionHostKind::Local,
            space_id: Some("space-teammate-core".to_owned()),
            repo_id: Some("acme/cielon-core".to_owned()),
            github_repo: Some("acme/cielon-core".to_owned()),
            branch: Some("fix/race-detector".to_owned()),
            title: "Maya's Mac: Telemetry race detector".to_owned(),
            org_role: OrgShareRole::Viewer,
            local_terminal_opt_in: false,
            local_write_opt_in: false,
            owner_only_approvals: true,
            frozen: false,
            archived: false,
            acl_version: 1,
            updated_at: now - 120_000,
            role: ShareRole::Viewer,
            members: vec![
                ShareMember {
                    user_id: "user-maya".to_owned(),
                    role: ShareRole::Owner,
                    invited_by: "user-maya".to_owned(),
                    created_at: now - 7_200_000,
                },
                ShareMember {
                    user_id: "user-leo".to_owned(),
                    role: ShareRole::Driver,
                    invited_by: "user-maya".to_owned(),
                    created_at: now - 5_400_000,
                },
                ShareMember {
                    user_id: user_id.clone(),
                    role: ShareRole::Viewer,
                    invited_by: "user-maya".to_owned(),
                    created_at: now - 900_000,
                },
            ],
            supports_control_grants: true,
            owner_driven_reason: None,
        };

        let mut mp = crate::write(&client.multiplayer);
        mp.shares.clear();
        mp.shares
            .insert(cloud_driver_share.chat_id.clone(), cloud_driver_share);
        mp.shares
            .insert(local_viewer_share.chat_id.clone(), local_viewer_share);
        mp.org_policies = OrgPolicies {
            allow_whole_org_share: true,
            allow_local_host_drivers: true,
            allow_local_vault_leases: false,
            default_local_approval_owner_only: true,
            org_cloud_enabled: true,
            org_cloud_member_monthly_credit_cap: Some(500),
        };
        mp.org_features = cielon_proto::OrgFeatures::default();
        mp.shared_feed_state = SubscriptionState::Ready;
        mp.shared_feed_error = None;
        let ws = client.workspace.snapshot();
        mp.rebuild_items(&user_id, &ws);
        drop(mp);

        let mut dm = lock(&self.multiplayer);
        dm.presence.insert(
            DEMO_SHARED_CLOUD_DRIVER_ID.to_owned(),
            vec![
                PresenceMember {
                    user_id: "user-maya".to_owned(),
                    device_id: DEMO_ORG_CLOUD_DEVICE.to_owned(),
                    state: PresenceState::Typing,
                    role: Some(ShareRole::Owner),
                    updated_at: now - 15_000,
                    viewport: None,
                    pointer: None,
                    open_door: None,
                    typing_draft: None,
                },
                PresenceMember {
                    user_id: user_id.clone(),
                    device_id: device_id.clone(),
                    state: PresenceState::Viewing,
                    role: Some(ShareRole::Driver),
                    updated_at: now - 5_000,
                    viewport: None,
                    pointer: None,
                    open_door: None,
                    typing_draft: None,
                },
            ],
        );
        dm.presence.insert(
            DEMO_SHARED_LOCAL_VIEWER_ID.to_owned(),
            vec![
                PresenceMember {
                    user_id: "user-maya".to_owned(),
                    device_id: DEMO_TEAMMATE_MAC_DEVICE.to_owned(),
                    state: PresenceState::Viewing,
                    role: Some(ShareRole::Owner),
                    updated_at: now - 60_000,
                    viewport: None,
                    pointer: None,
                    open_door: None,
                    typing_draft: None,
                },
                PresenceMember {
                    user_id: "user-leo".to_owned(),
                    device_id: "leo-mbp".to_owned(),
                    state: PresenceState::Commenting,
                    role: Some(ShareRole::Driver),
                    updated_at: now - 30_000,
                    viewport: None,
                    pointer: None,
                    open_door: None,
                    typing_draft: None,
                },
                PresenceMember {
                    user_id,
                    device_id,
                    state: PresenceState::Viewing,
                    role: Some(ShareRole::Viewer),
                    updated_at: now - 3_000,
                    viewport: None,
                    pointer: None,
                    open_door: None,
                    typing_draft: None,
                },
            ],
        );
        dm.comments.insert(
            DEMO_SHARED_CLOUD_DRIVER_ID.to_owned(),
            vec![SessionComment {
                seq: 1,
                rev_seq: None,
                id: "demo-comment-cloud-1".to_owned(),
                chat_id: DEMO_SHARED_CLOUD_DRIVER_ID.to_owned(),
                author_user_id: "user-maya".to_owned(),
                body: "Double-check JWKS cache TTL before rolling out to prod.".to_owned(),
                reply_to_message_id: Some("dscd-m2".to_owned()),
                mentions: Vec::new(),
                created_at: now - 90_000,
                edited_at: None,
                deleted_at: None,
                ..Default::default()
            }],
        );
        dm.comments.insert(
            DEMO_SHARED_LOCAL_VIEWER_ID.to_owned(),
            vec![
                SessionComment {
                    seq: 2,
                    rev_seq: None,
                    id: "demo-comment-viewer-1".to_owned(),
                    chat_id: DEMO_SHARED_LOCAL_VIEWER_ID.to_owned(),
                    author_user_id: "user-leo".to_owned(),
                    body: "Reproduced the shutdown panic on macOS 15 — watch the mutex drop order."
                        .to_owned(),
                    reply_to_message_id: Some("dslv-m2".to_owned()),
                    mentions: Vec::new(),
                    created_at: now - 150_000,
                    edited_at: None,
                    deleted_at: None,
                    ..Default::default()
                },
                SessionComment {
                    seq: 3,
                    rev_seq: None,
                    id: "demo-comment-viewer-2".to_owned(),
                    chat_id: DEMO_SHARED_LOCAL_VIEWER_ID.to_owned(),
                    author_user_id: "user-maya".to_owned(),
                    body: "Adding a regression test next.".to_owned(),
                    reply_to_message_id: None,
                    mentions: Vec::new(),
                    created_at: now - 80_000,
                    edited_at: None,
                    deleted_at: None,
                    ..Default::default()
                },
            ],
        );
        dm.next_seq = 4;
    }

    pub(crate) fn multiplayer_state_for(
        &self,
        chat_id: &str,
    ) -> (Vec<PresenceMember>, Vec<SessionComment>, SubscriptionState) {
        let dm = lock(&self.multiplayer);
        let presence = dm.presence.get(chat_id).cloned().unwrap_or_default();
        let mut comments = dm.comments.get(chat_id).cloned().unwrap_or_default();
        comments.sort_by(|a, b| a.seq.cmp(&b.seq).then_with(|| a.id.cmp(&b.id)));
        (presence, comments, SubscriptionState::Ready)
    }

    pub(crate) fn post_comment(
        &self,
        chat_id: &str,
        body: String,
        reply_to_message_id: Option<String>,
    ) -> Result<SessionComment> {
        let client = self.client()?;
        let mut dm = lock(&self.multiplayer);
        let seq = dm.next_seq;
        dm.next_seq += 1;
        let comment = SessionComment {
            seq,
            rev_seq: None,
            id: format!("demo-comment-{}", crate::new_id()),
            chat_id: chat_id.to_owned(),
            author_user_id: client.credentials.user_id().to_owned(),
            body,
            reply_to_message_id,
            mentions: Vec::new(),
            created_at: now_ms(),
            edited_at: None,
            deleted_at: None,
            ..Default::default()
        };
        dm.comments
            .entry(chat_id.to_owned())
            .or_default()
            .push(comment.clone());
        Ok(comment)
    }

    pub(crate) fn edit_comment(
        &self,
        chat_id: &str,
        comment_id: &str,
        body: String,
    ) -> Result<SessionComment> {
        let mut dm = lock(&self.multiplayer);
        let seq = dm.next_seq;
        dm.next_seq += 1;
        let list = dm
            .comments
            .get_mut(chat_id)
            .ok_or_else(|| ClientError::NotFound(comment_id.to_owned()))?;
        let comment = list
            .iter_mut()
            .find(|c| c.id == comment_id)
            .ok_or_else(|| ClientError::NotFound(comment_id.to_owned()))?;
        comment.body = body;
        comment.edited_at = Some(now_ms());
        comment.rev_seq = Some(seq);
        Ok(comment.clone())
    }

    pub(crate) fn delete_comment(&self, chat_id: &str, comment_id: &str) -> Result<()> {
        let mut dm = lock(&self.multiplayer);
        let seq = dm.next_seq;
        dm.next_seq += 1;
        let list = dm
            .comments
            .get_mut(chat_id)
            .ok_or_else(|| ClientError::NotFound(comment_id.to_owned()))?;
        let comment = list
            .iter_mut()
            .find(|c| c.id == comment_id)
            .ok_or_else(|| ClientError::NotFound(comment_id.to_owned()))?;
        comment.deleted_at = Some(now_ms());
        comment.rev_seq = Some(seq);
        Ok(())
    }

    pub(crate) fn set_presence(&self, chat_id: &str, state: PresenceState) -> Result<()> {
        let client = self.client()?;
        let user_id = client.credentials.user_id().to_owned();
        let device_id = client.config.device_id.clone();
        let role = client
            .resolve_chat_meta(chat_id)
            .map(|m| m.share_role);
        let now = now_ms();
        let mut dm = lock(&self.multiplayer);
        let members = dm.presence.entry(chat_id.to_owned()).or_default();
        if let Some(existing) = members
            .iter_mut()
            .find(|m| m.user_id == user_id && m.device_id == device_id)
        {
            existing.state = state;
            existing.role = role;
            existing.updated_at = now;
        } else {
            members.push(PresenceMember {
                user_id,
                device_id,
                state,
                role,
                updated_at: now,
                viewport: None,
                pointer: None,
                open_door: None,
                typing_draft: None,
            });
        }
        Ok(())
    }

    pub(crate) fn fork_chat(
        &self,
        source_chat_id: &str,
        target: &ForkTarget,
        at_message_id: Option<&str>,
    ) -> Result<ForkChatResult> {
        let client = self.client()?;
        let meta = client
            .resolve_chat_meta(source_chat_id)
            .ok_or_else(|| ClientError::NotFound(source_chat_id.to_owned()))?;
        let all_entries = if let Some(core) = client.session_core(source_chat_id) {
            core.doc().read_entries().map_err(doc_err)?
        } else {
            self.session_doc(source_chat_id)?
                .read_entries()
                .map_err(doc_err)?
        };
        let clean_at = at_message_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let copied: Vec<SessionMessageEntry> = if let Some(ref at_id) = clean_at {
            let idx = all_entries
                .iter()
                .position(|e| e.id == *at_id)
                .ok_or_else(|| {
                    ClientError::InvalidArgument(format!(
                        "message {at_id} not found in source chat {source_chat_id}"
                    ))
                })?;
            all_entries[..=idx].to_vec()
        } else {
            all_entries
        };

        let new_chat_id = format!("fork-{}", crate::new_id());
        let now = Utc::now();
        let (device_id, space_id, cwd, branch) = match target {
            ForkTarget::LocalSpace {
                space_id,
                branch,
                create_worktree,
            } => {
                let (state, _) = client.workspace.state();
                let space = state
                    .spaces
                    .iter()
                    .find(|s| s.id == *space_id)
                    .ok_or_else(|| ClientError::NotFound(space_id.clone()))?;
                let cwd = if *create_worktree {
                    format!(
                        "{}/.worktrees/{}",
                        space.path,
                        &new_chat_id[..12.min(new_chat_id.len())]
                    )
                } else {
                    space.path.clone()
                };
                (
                    space.device_id.clone(),
                    Some(space.id.clone()),
                    Some(cwd),
                    branch.clone(),
                )
            }
            ForkTarget::Cloud { branch, scope, .. } => {
                let prefix = if *scope == CloudScope::Org {
                    cielon_proto::ORG_CLOUD_DEVICE_PREFIX
                } else {
                    cielon_proto::CLOUD_DEVICE_PREFIX
                };
                (
                    format!("{prefix}fork"),
                    None,
                    Some("/workspace".to_owned()),
                    branch.clone(),
                )
            }
        };

        let source_title = meta
            .title
            .unwrap_or_else(|| source_chat_id.to_owned());
        let chat = Chat {
            id: new_chat_id.clone(),
            device_id,
            title: Some(format!("Fork of {source_title}")),
            archived: false,
            cwd,
            branch,
            checkout_id: None,
            source_context: None,
            config: meta.config,
            last_message_preview: copied.last().and_then(|e| {
                e.parts.iter().find_map(|p| match p {
                    MessagePart::Text { text, .. } => Some(cielon_proto::view::single_line(text)),
                    _ => None,
                })
            }),
            last_message_at: copied.last().map(|_| now),
            created_at: now,
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id,
            last_seen_at: Some(now),
            room_gen: Some(2),
            parent_chat_id: None,
            child_kind: None,
            api_usage: None,
            kind: Default::default(),
            navigator: None,
            sleep: None,
        };
        let copied_messages = copied.len();
        lock(&self.forked_entries).insert(new_chat_id.clone(), copied);
        client.registry_write(|doc| doc.upsert_chat(&chat))?;
        Ok(ForkChatResult {
            chat_id: new_chat_id,
            chat,
            forked_from: ForkOrigin {
                source_chat_id: source_chat_id.to_owned(),
                at_message_id: clean_at,
                forked_at_ms: now.timestamp_millis(),
                forked_by_user_id: Some(client.credentials.user_id().to_owned()),
                base_head_seq: None,
                base_branch: None,
            },
            copied_messages,
        })
    }
}

fn demo_shared_entries(chat_id: &str, host: &str, now: i64) -> Vec<SessionMessageEntry> {
    if chat_id == DEMO_SHARED_CLOUD_DRIVER_ID {
        vec![
            transcripts::entry(
                "dscd-m1",
                MessageRole::User,
                "user-maya",
                now - 95_000,
                vec![transcripts::text(
                    "t1",
                    "Can you audit JWT verification and JWKS caching in the auth middleware?",
                )],
            ),
            transcripts::entry(
                "dscd-m2",
                MessageRole::Assistant,
                host,
                now - 45_000,
                vec![transcripts::text(
                    "t2",
                    "Checked `middleware/auth.ts`: tokens enforce `alg: RS256` and validate `iss`/`aud`, and JWKS refresh now bounds stale-while-revalidate to 60s.",
                )],
            ),
        ]
    } else {
        vec![
            transcripts::entry(
                "dslv-m1",
                MessageRole::User,
                "user-maya",
                now - 180_000,
                vec![transcripts::text(
                    "t1",
                    "Let's isolate the telemetry flush race under shutdown.",
                )],
            ),
            transcripts::entry(
                "dslv-m2",
                MessageRole::Assistant,
                host,
                now - 120_000,
                vec![transcripts::text(
                    "t2",
                    "Found a lock-order inversion between `FlushWorker` and `MetricRegistry::drop` on macOS. Moving channel closure before joining fixes the shutdown hang.",
                )],
            ),
        ]
    }
}

fn words(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b' ' || bytes[i] == b'\n' {
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\n') {
                i += 1;
            }
            out.push(&body[start..i]);
            start = i;
        } else {
            i += 1;
        }
    }
    if start < body.len() {
        out.push(&body[start..]);
    }
    out
}

fn text_hash(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}
