use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};

use async_trait::async_trait;
use futures::Stream;
use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::{mpsc, watch};

use cielon_proto::{
    AccessMode, AgentEvent, BackgroundTask, DoneStatus, HarnessId, Model, ReasoningLevel,
    RunRequest, SteeringMode, UserInputAnswer, UserInputQuestion,
};

use crate::{Harness, HarnessError, RunControls, SteerMessage};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Deterministic async barrier for synchronizing scripted turns with test assertions.
#[derive(Clone)]
pub struct Gate {
    entered_tx: watch::Sender<usize>,
    opened_tx: watch::Sender<bool>,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    pub fn new() -> Self {
        Self {
            entered_tx: watch::channel(0).0,
            opened_tx: watch::channel(false).0,
        }
    }

    /// Release all tasks currently waiting on this gate and any future callers.
    pub fn open(&self) {
        self.opened_tx.send_replace(true);
    }

    pub fn is_open(&self) -> bool {
        *self.opened_tx.borrow()
    }

    pub fn entered_count(&self) -> usize {
        *self.entered_tx.borrow()
    }

    /// Wait until at least one scripted turn has reached this gate.
    pub async fn wait_entered(&self) {
        self.wait_entered_n(1).await;
    }

    /// Wait until at least `count` scripted turns have reached this gate.
    pub async fn wait_entered_n(&self, count: usize) {
        let mut rx = self.entered_tx.subscribe();
        let _ = rx.wait_for(|n| *n >= count).await;
    }

    /// Enter the barrier and wait until [`Gate::open`] is called.
    pub async fn wait(&self) {
        self.entered_tx.send_modify(|n| *n += 1);
        let mut rx = self.opened_tx.subscribe();
        let _ = rx.wait_for(|open| *open).await;
    }
}

#[derive(Debug, Clone)]
pub struct RecordedSteer {
    pub prompt: String,
    pub message_id: Option<String>,
    pub attachments: Vec<String>,
    pub config: Option<Box<RunRequest>>,
}

impl From<&SteerMessage> for RecordedSteer {
    fn from(steer: &SteerMessage) -> Self {
        Self {
            prompt: steer.prompt.clone(),
            message_id: steer.message_id.clone(),
            attachments: steer.attachments.clone(),
            config: steer.config.clone(),
        }
    }
}

type InputAnswerHandler = Box<dyn FnOnce(Vec<UserInputAnswer>) -> Vec<AgentEvent> + Send>;
type SteerHandler = Box<dyn FnMut(&SteerMessage) -> TurnScript + Send>;
type StopHandler = Box<dyn FnMut(Option<u64>) -> Vec<AgentEvent> + Send>;
type InterruptHandler = Box<dyn FnOnce() -> Vec<AgentEvent> + Send>;
type DefaultTurnFactory = Arc<dyn Fn(&RunRequest, usize) -> TurnScript + Send + Sync>;

enum TurnStep {
    Emit(AgentEvent),
    EmitErr(HarnessError),
    WaitForGate(Gate),
    HangForever,
    DropStreamWithoutDone,
    RequestInput {
        questions: Vec<UserInputQuestion>,
        on_answer: Option<InputAnswerHandler>,
    },
    SpawnBackground {
        tasks: Vec<BackgroundTask>,
        count: usize,
        wake_gate: Option<Gate>,
    },
    EmitSubagent {
        parent_tool_use_id: String,
        event: AgentEvent,
    },
}

/// Declarative per-turn behavior script executed by [`ScriptedHarness`].
pub struct TurnScript {
    steps: Vec<TurnStep>,
    on_steer: Option<SteerHandler>,
    on_stop_turn: Option<StopHandler>,
    on_interrupt: Option<InterruptHandler>,
    late_after_stop: Vec<AgentEvent>,
    fail_resume_unrestorable: Option<String>,
    park_after_turn: bool,
}

impl Default for TurnScript {
    fn default() -> Self {
        Self::new()
    }
}

impl TurnScript {
    pub fn new() -> Self {
        Self {
            steps: Vec::new(),
            on_steer: None,
            on_stop_turn: None,
            on_interrupt: None,
            late_after_stop: Vec::new(),
            fail_resume_unrestorable: None,
            park_after_turn: false,
        }
    }

    /// Standard completing turn: `SessionStarted` -> `TextDelta` -> `Done(Completed)`.
    pub fn completed(
        harness: HarnessId,
        session_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Self {
        let session_id = session_id.into();
        Self::new()
            .emit(AgentEvent::SessionStarted {
                harness,
                model: "scripted-model".into(),
                tools: Vec::new(),
                cwd: String::new(),
                session_id: session_id.clone(),
                assistant_message_id: format!("a-{session_id}"),
            })
            .emit(AgentEvent::TextDelta { text: text.into() })
            .emit(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some(session_id),
            })
    }

    pub fn emit(mut self, event: AgentEvent) -> Self {
        self.steps.push(TurnStep::Emit(event));
        self
    }

    pub fn emit_text(self, text: impl Into<String>) -> Self {
        self.emit(AgentEvent::TextDelta { text: text.into() })
    }

    pub fn emit_done(self, status: DoneStatus) -> Self {
        self.emit(AgentEvent::Done {
            status,
            result: None,
            error: None,
            session_id: None,
        })
    }

    pub fn emit_err(mut self, err: HarnessError) -> Self {
        self.steps.push(TurnStep::EmitErr(err));
        self
    }

    pub fn wait_for_gate(mut self, gate: Gate) -> Self {
        self.steps.push(TurnStep::WaitForGate(gate));
        self
    }

    pub fn hang_forever(mut self) -> Self {
        self.steps.push(TurnStep::HangForever);
        self
    }

    pub fn drop_stream_without_done(mut self) -> Self {
        self.steps.push(TurnStep::DropStreamWithoutDone);
        self
    }

    pub fn request_input(mut self, questions: Vec<UserInputQuestion>) -> Self {
        self.steps.push(TurnStep::RequestInput {
            questions,
            on_answer: None,
        });
        self
    }

    pub fn request_input_then(
        mut self,
        questions: Vec<UserInputQuestion>,
        on_answer: impl FnOnce(Vec<UserInputAnswer>) -> Vec<AgentEvent> + Send + 'static,
    ) -> Self {
        self.steps.push(TurnStep::RequestInput {
            questions,
            on_answer: Some(Box::new(on_answer)),
        });
        self
    }

    pub fn spawn_background(mut self, tasks: Vec<BackgroundTask>) -> Self {
        let count = tasks.len().max(1);
        self.steps.push(TurnStep::SpawnBackground {
            tasks,
            count,
            wake_gate: None,
        });
        self
    }

    pub fn spawn_background_waking_on(
        mut self,
        tasks: Vec<BackgroundTask>,
        wake_gate: Gate,
    ) -> Self {
        let count = tasks.len().max(1);
        self.steps.push(TurnStep::SpawnBackground {
            tasks,
            count,
            wake_gate: Some(wake_gate),
        });
        self
    }

    pub fn emit_subagent(
        mut self,
        parent_tool_use_id: impl Into<String>,
        event: AgentEvent,
    ) -> Self {
        self.steps.push(TurnStep::EmitSubagent {
            parent_tool_use_id: parent_tool_use_id.into(),
            event,
        });
        self
    }

    /// Handle incoming [`SteerMessage`]s on `controls.steering` by executing the returned [`TurnScript`].
    /// Automatically keeps the stream alive after the initial turn finishes to accept steers.
    pub fn on_steer(
        mut self,
        handler: impl FnMut(&SteerMessage) -> TurnScript + Send + 'static,
    ) -> Self {
        self.on_steer = Some(Box::new(handler));
        self.park_after_turn = true;
        self
    }

    /// Handle `controls.turn.stop_requested_for()` by emitting the returned events.
    pub fn on_stop_turn(
        mut self,
        handler: impl FnMut(Option<u64>) -> Vec<AgentEvent> + Send + 'static,
    ) -> Self {
        self.on_stop_turn = Some(Box::new(handler));
        self
    }

    /// Handle `controls.interrupt.cancelled()` by emitting the returned events before closing.
    pub fn on_interrupt(
        mut self,
        handler: impl FnOnce() -> Vec<AgentEvent> + Send + 'static,
    ) -> Self {
        self.on_interrupt = Some(Box::new(handler));
        self
    }

    /// Emit a late event after a turn stop is triggered (useful for testing generation-scoped stop filtering).
    pub fn emit_late_after_stop(mut self, event: AgentEvent) -> Self {
        self.late_after_stop.push(event);
        self
    }

    /// If `request.resume.is_some()`, immediately fail `Harness::run` with an unrestorable session error.
    pub fn fail_resume_unrestorable(mut self, message: impl Into<String>) -> Self {
        self.fail_resume_unrestorable = Some(message.into());
        self
    }

    /// Keep the stream alive after finishing the initial turn (parked idle) until steered or interrupted.
    pub fn park_after_turn(mut self) -> Self {
        self.park_after_turn = true;
        self
    }
}

#[derive(Clone, Debug)]
struct Capabilities {
    id: HarnessId,
    display_name: &'static str,
    supports_steering: bool,
    steering_mode: SteeringMode,
    reasoning_levels: &'static [ReasoningLevel],
    deterministic_turn_end: bool,
    authoritative_prompt_end: bool,
    wakes_on_background: bool,
    stops_when_idle: bool,
    stops_turn_in_place: bool,
    steer_stops_tool: bool,
    reconfigures_in_place: bool,
    access_modes: &'static [AccessMode],
    supports_plan: bool,
    prewarms: bool,
}

const CLAUDE_REASONING: &[ReasoningLevel] = &[
    ReasoningLevel::Low,
    ReasoningLevel::Medium,
    ReasoningLevel::High,
    ReasoningLevel::XHigh,
    ReasoningLevel::Max,
];

const CODEX_REASONING: &[ReasoningLevel] = &[
    ReasoningLevel::Minimal,
    ReasoningLevel::Low,
    ReasoningLevel::Medium,
    ReasoningLevel::High,
    ReasoningLevel::XHigh,
    ReasoningLevel::Max,
    ReasoningLevel::Ultra,
    ReasoningLevel::Persistent,
];

const GROK_REASONING: &[ReasoningLevel] = &[
    ReasoningLevel::Low,
    ReasoningLevel::Medium,
    ReasoningLevel::High,
];

const GROK_ACCESS: &[AccessMode] = &[AccessMode::Auto, AccessMode::FullAccess];
const MUSE_ACCESS: &[AccessMode] = &[AccessMode::Supervised, AccessMode::FullAccess];
const FULL_ONLY_ACCESS: &[AccessMode] = &[AccessMode::FullAccess];

#[derive(Default)]
struct Recorder {
    requests: Mutex<Vec<RunRequest>>,
    steers: Mutex<Vec<RecordedSteer>>,
    input_answers: Mutex<Vec<Vec<UserInputAnswer>>>,
    access_modes: Mutex<Vec<AccessMode>>,
    active_turns: AtomicUsize,
    disposed: AtomicUsize,
}

struct TurnActivityToken {
    recorder: Arc<Recorder>,
    active: AtomicBool,
}

impl TurnActivityToken {
    fn acquire(recorder: Arc<Recorder>) -> Arc<Self> {
        recorder.active_turns.fetch_add(1, Ordering::SeqCst);
        Arc::new(Self {
            recorder,
            active: AtomicBool::new(true),
        })
    }

    fn finish(&self) {
        if self.active.swap(false, Ordering::SeqCst) {
            self.recorder.active_turns.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for TurnActivityToken {
    fn drop(&mut self) {
        self.finish();
    }
}

struct TrackedStream {
    inner: BoxStream<'static, Result<AgentEvent, HarnessError>>,
    driver: Option<tokio::task::JoinHandle<()>>,
    recorder: Arc<Recorder>,
    turn_token: Arc<TurnActivityToken>,
}

impl Stream for TrackedStream {
    type Item = Result<AgentEvent, HarnessError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl Drop for TrackedStream {
    fn drop(&mut self) {
        self.turn_token.finish();
        if let Some(driver) = self.driver.take() {
            driver.abort();
        }
        self.recorder.disposed.fetch_add(1, Ordering::SeqCst);
    }
}

/// Unified programmable test harness supporting capability presets, declarative turn scripts,
/// synchronization gates, and an assertion recorder.
pub struct ScriptedHarness {
    caps: Capabilities,
    models: Mutex<Vec<Model>>,
    turns: Mutex<VecDeque<TurnScript>>,
    default_turn: Mutex<Option<DefaultTurnFactory>>,
    recorder: Arc<Recorder>,
    run_counter: AtomicUsize,
}

impl ScriptedHarness {
    pub fn as_mock() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Mock,
            display_name: "Scripted Mock",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: &[ReasoningLevel::Medium],
            deterministic_turn_end: true,
            authoritative_prompt_end: true,
            wakes_on_background: false,
            stops_when_idle: false,
            stops_turn_in_place: true,
            steer_stops_tool: false,
            reconfigures_in_place: false,
            access_modes: &AccessMode::WITH_AUTO,
            supports_plan: true,
            prewarms: false,
        })
    }

    pub fn as_claude() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::ClaudeCode,
            display_name: "Claude Code",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: CLAUDE_REASONING,
            deterministic_turn_end: true,
            authoritative_prompt_end: true,
            wakes_on_background: true,
            stops_when_idle: true,
            stops_turn_in_place: true,
            steer_stops_tool: true,
            reconfigures_in_place: true,
            access_modes: &AccessMode::WITH_AUTO,
            supports_plan: true,
            prewarms: true,
        })
    }

    pub fn as_codex() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Codex,
            display_name: "Codex",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: CODEX_REASONING,
            deterministic_turn_end: true,
            authoritative_prompt_end: true,
            wakes_on_background: false,
            stops_when_idle: false,
            stops_turn_in_place: true,
            steer_stops_tool: false,
            reconfigures_in_place: true,
            access_modes: &AccessMode::WITH_AUTO,
            supports_plan: true,
            prewarms: true,
        })
    }

    pub fn as_acp_grok() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Grok,
            display_name: "Grok",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: GROK_REASONING,
            deterministic_turn_end: false,
            authoritative_prompt_end: true,
            wakes_on_background: false,
            stops_when_idle: false,
            stops_turn_in_place: true,
            steer_stops_tool: false,
            reconfigures_in_place: true,
            access_modes: GROK_ACCESS,
            supports_plan: false,
            prewarms: false,
        })
    }

    pub fn as_acp_antigravity() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Antigravity,
            display_name: "Antigravity",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: &[],
            deterministic_turn_end: false,
            authoritative_prompt_end: true,
            wakes_on_background: false,
            stops_when_idle: false,
            stops_turn_in_place: true,
            steer_stops_tool: false,
            reconfigures_in_place: true,
            access_modes: &AccessMode::WITH_AUTO,
            supports_plan: false,
            prewarms: false,
        })
    }

    pub fn as_opencode() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Opencode,
            display_name: "OpenCode",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: CLAUDE_REASONING,
            deterministic_turn_end: true,
            authoritative_prompt_end: true,
            wakes_on_background: false,
            stops_when_idle: false,
            stops_turn_in_place: true,
            steer_stops_tool: false,
            reconfigures_in_place: true,
            access_modes: &AccessMode::ALL,
            supports_plan: true,
            prewarms: false,
        })
    }

    pub fn as_pi() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Pi,
            display_name: "Pi",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: &[],
            deterministic_turn_end: true,
            authoritative_prompt_end: true,
            wakes_on_background: false,
            stops_when_idle: false,
            stops_turn_in_place: false,
            steer_stops_tool: false,
            reconfigures_in_place: true,
            access_modes: FULL_ONLY_ACCESS,
            supports_plan: false,
            prewarms: false,
        })
    }

    pub fn as_omp() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Omp,
            display_name: "Oh My Pi",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: &[],
            deterministic_turn_end: true,
            authoritative_prompt_end: true,
            wakes_on_background: false,
            stops_when_idle: false,
            stops_turn_in_place: false,
            steer_stops_tool: false,
            reconfigures_in_place: true,
            access_modes: FULL_ONLY_ACCESS,
            supports_plan: false,
            prewarms: false,
        })
    }

    pub fn as_muse() -> Self {
        Self::from_caps(Capabilities {
            id: HarnessId::Muse,
            display_name: "Muse Code",
            supports_steering: true,
            steering_mode: SteeringMode::StepBoundary,
            reasoning_levels: &[],
            deterministic_turn_end: true,
            authoritative_prompt_end: true,
            wakes_on_background: true,
            stops_when_idle: false,
            stops_turn_in_place: true,
            steer_stops_tool: false,
            reconfigures_in_place: true,
            access_modes: MUSE_ACCESS,
            supports_plan: false,
            prewarms: false,
        })
    }

    fn from_caps(caps: Capabilities) -> Self {
        Self {
            caps,
            models: Mutex::new(Vec::new()),
            turns: Mutex::new(VecDeque::new()),
            default_turn: Mutex::new(None),
            recorder: Arc::new(Recorder::default()),
            run_counter: AtomicUsize::new(0),
        }
    }

    pub fn with_id(mut self, id: HarnessId) -> Self {
        self.caps.id = id;
        self
    }

    pub fn with_steering(mut self, supports: bool, mode: SteeringMode) -> Self {
        self.caps.supports_steering = supports;
        self.caps.steering_mode = mode;
        self
    }

    pub fn with_access_modes(mut self, modes: &'static [AccessMode]) -> Self {
        self.caps.access_modes = modes;
        self
    }

    pub fn with_deterministic_turn_end(mut self, value: bool) -> Self {
        self.caps.deterministic_turn_end = value;
        self
    }

    pub fn with_authoritative_prompt_end(mut self, value: bool) -> Self {
        self.caps.authoritative_prompt_end = value;
        self
    }

    pub fn with_stops_turn_in_place(mut self, value: bool) -> Self {
        self.caps.stops_turn_in_place = value;
        self
    }

    pub fn with_steer_stops_tool(mut self, value: bool) -> Self {
        self.caps.steer_stops_tool = value;
        self
    }

    pub fn with_wakes_on_background(mut self, value: bool) -> Self {
        self.caps.wakes_on_background = value;
        self
    }

    pub fn with_stops_when_idle(mut self, value: bool) -> Self {
        self.caps.stops_when_idle = value;
        self
    }

    pub fn with_reconfigures_in_place(mut self, value: bool) -> Self {
        self.caps.reconfigures_in_place = value;
        self
    }

    pub fn with_supports_plan(mut self, value: bool) -> Self {
        self.caps.supports_plan = value;
        self
    }

    pub fn with_models(self, models: Vec<Model>) -> Self {
        *lock(&self.models) = models;
        self
    }

    pub fn push_turn(self, script: TurnScript) -> Self {
        lock(&self.turns).push_back(script);
        self
    }

    pub fn enqueue_turn(&self, script: TurnScript) {
        lock(&self.turns).push_back(script);
    }

    pub fn with_default_turn(
        self,
        factory: impl Fn(&RunRequest, usize) -> TurnScript + Send + Sync + 'static,
    ) -> Self {
        *lock(&self.default_turn) = Some(Arc::new(factory));
        self
    }

    pub fn captured_requests(&self) -> Vec<RunRequest> {
        lock(&self.recorder.requests).clone()
    }

    pub fn captured_steers(&self) -> Vec<RecordedSteer> {
        lock(&self.recorder.steers).clone()
    }

    pub fn captured_input_answers(&self) -> Vec<Vec<UserInputAnswer>> {
        lock(&self.recorder.input_answers).clone()
    }

    pub fn active_turn_count(&self) -> usize {
        self.recorder.active_turns.load(Ordering::SeqCst)
    }

    pub fn disposed_count(&self) -> usize {
        self.recorder.disposed.load(Ordering::SeqCst)
    }

    pub fn observed_access_modes(&self) -> Vec<AccessMode> {
        lock(&self.recorder.access_modes).clone()
    }
}

enum StepFlow {
    Continue,
    Stopped,
    Interrupted,
    DropStream,
}

async fn send_events(
    tx: &mpsc::Sender<Result<AgentEvent, HarnessError>>,
    events: Vec<AgentEvent>,
) -> bool {
    for event in events {
        if tx.send(Ok(event)).await.is_err() {
            return false;
        }
    }
    true
}

async fn run_turn_script(
    mut script: TurnScript,
    tx: &mpsc::Sender<Result<AgentEvent, HarnessError>>,
    controls: &mut RunControls,
    recorder: &Arc<Recorder>,
    turn_token: &Arc<TurnActivityToken>,
) {
    let mut on_steer = script.on_steer.take();
    let mut on_stop_turn = script.on_stop_turn.take();
    let mut on_interrupt = script.on_interrupt.take();
    let mut late_after_stop = std::mem::take(&mut script.late_after_stop);
    let park_after_turn = script.park_after_turn;
    let mut pending_steer_scripts: VecDeque<TurnScript> = VecDeque::new();

    let flow = run_steps(
        script.steps,
        tx,
        controls,
        recorder,
        &mut on_steer,
        &mut on_stop_turn,
        &mut on_interrupt,
        &mut late_after_stop,
        &mut pending_steer_scripts,
    )
    .await;

    turn_token.finish();

    match flow {
        StepFlow::Interrupted | StepFlow::DropStream => return,
        StepFlow::Continue | StepFlow::Stopped => {}
    }

    // Drain any steers captured mid-turn before parking.
    while let Some(steer_script) = pending_steer_scripts.pop_front() {
        let steer_token = TurnActivityToken::acquire(recorder.clone());
        let sub_flow = run_steps(
            steer_script.steps,
            tx,
            controls,
            recorder,
            &mut on_steer,
            &mut on_stop_turn,
            &mut on_interrupt,
            &mut late_after_stop,
            &mut pending_steer_scripts,
        )
        .await;
        steer_token.finish();
        if matches!(sub_flow, StepFlow::Interrupted | StepFlow::DropStream) {
            return;
        }
    }

    if !park_after_turn {
        return;
    }

    // Parked idle: wait for steers, stops, or interrupts.
    loop {
        tokio::select! {
            biased;
            _ = controls.interrupt.cancelled() => {
                if let Some(handler) = on_interrupt.take() {
                    let _ = send_events(tx, handler()).await;
                }
                return;
            }
            target_gen = controls.turn.stop_requested_for() => {
                if let Some(handler) = on_stop_turn.as_mut() {
                    if !send_events(tx, handler(target_gen)).await {
                        return;
                    }
                }
                if !late_after_stop.is_empty()
                    && !send_events(tx, std::mem::take(&mut late_after_stop)).await
                {
                    return;
                }
            }
            maybe_steer = controls.steering.recv() => {
                let Some(steer) = maybe_steer else {
                    return;
                };
                lock(&recorder.steers).push(RecordedSteer::from(&steer));
                let Some(handler) = on_steer.as_mut() else {
                    continue;
                };
                let next_script = handler(&steer);
                let steer_token = TurnActivityToken::acquire(recorder.clone());
                let sub_flow = run_steps(
                    next_script.steps,
                    tx,
                    controls,
                    recorder,
                    &mut on_steer,
                    &mut on_stop_turn,
                    &mut on_interrupt,
                    &mut late_after_stop,
                    &mut pending_steer_scripts,
                )
                .await;
                steer_token.finish();
                if matches!(sub_flow, StepFlow::Interrupted | StepFlow::DropStream) {
                    return;
                }
                while let Some(queued) = pending_steer_scripts.pop_front() {
                    let queued_token = TurnActivityToken::acquire(recorder.clone());
                    let q_flow = run_steps(
                        queued.steps,
                        tx,
                        controls,
                        recorder,
                        &mut on_steer,
                        &mut on_stop_turn,
                        &mut on_interrupt,
                        &mut late_after_stop,
                        &mut pending_steer_scripts,
                    )
                    .await;
                    queued_token.finish();
                    if matches!(q_flow, StepFlow::Interrupted | StepFlow::DropStream) {
                        return;
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_steps(
    steps: Vec<TurnStep>,
    tx: &mpsc::Sender<Result<AgentEvent, HarnessError>>,
    controls: &mut RunControls,
    recorder: &Arc<Recorder>,
    on_steer: &mut Option<SteerHandler>,
    on_stop_turn: &mut Option<StopHandler>,
    on_interrupt: &mut Option<InterruptHandler>,
    late_after_stop: &mut Vec<AgentEvent>,
    pending_steer_scripts: &mut VecDeque<TurnScript>,
) -> StepFlow {
    for step in steps {
        match step {
            TurnStep::Emit(event) => {
                if tx.send(Ok(event)).await.is_err() {
                    return StepFlow::DropStream;
                }
            }
            TurnStep::EmitErr(err) => {
                let _ = tx.send(Err(err)).await;
                return StepFlow::DropStream;
            }
            TurnStep::DropStreamWithoutDone => {
                return StepFlow::DropStream;
            }
            TurnStep::EmitSubagent {
                parent_tool_use_id,
                event,
            } => {
                let wrapped = AgentEvent::Subagent {
                    parent_tool_use_id,
                    event: Box::new(event),
                };
                if tx.send(Ok(wrapped)).await.is_err() {
                    return StepFlow::DropStream;
                }
            }
            TurnStep::SpawnBackground {
                tasks,
                count,
                wake_gate,
            } => {
                controls.turn.set_background(count);
                controls.turn.set_background_processes(tasks);
                if let Some(gate) = wake_gate {
                    let turn = controls.turn.clone();
                    tokio::spawn(async move {
                        gate.wait().await;
                        turn.set_background(0);
                        turn.set_background_processes(Vec::new());
                        turn.note_wake();
                    });
                }
            }
            TurnStep::WaitForGate(gate) => {
                let wait_fut = gate.wait();
                tokio::pin!(wait_fut);
                let flow = await_reactive(
                    wait_fut,
                    tx,
                    controls,
                    recorder,
                    on_steer,
                    on_stop_turn,
                    on_interrupt,
                    late_after_stop,
                    pending_steer_scripts,
                )
                .await;
                if !matches!(flow, StepFlow::Continue) {
                    return flow;
                }
            }
            TurnStep::HangForever => {
                let forever = futures::future::pending::<()>();
                tokio::pin!(forever);
                let flow = await_reactive(
                    forever,
                    tx,
                    controls,
                    recorder,
                    on_steer,
                    on_stop_turn,
                    on_interrupt,
                    late_after_stop,
                    pending_steer_scripts,
                )
                .await;
                if !matches!(flow, StepFlow::Continue) {
                    return flow;
                }
            }
            TurnStep::RequestInput {
                questions,
                on_answer,
            } => {
                let rx = (controls.request_input)(questions);
                tokio::pin!(rx);
                let answer = loop {
                    let has_stop = on_stop_turn.is_some() || !late_after_stop.is_empty();
                    tokio::select! {
                        biased;
                        _ = controls.interrupt.cancelled() => {
                            if let Some(handler) = on_interrupt.take() {
                                let _ = send_events(tx, handler()).await;
                            }
                            return StepFlow::Interrupted;
                        }
                        target_gen = controls.turn.stop_requested_for(), if has_stop => {
                            if let Some(handler) = on_stop_turn.as_mut() {
                                if !send_events(tx, handler(target_gen)).await {
                                    return StepFlow::DropStream;
                                }
                            }
                            if !late_after_stop.is_empty()
                                && !send_events(tx, std::mem::take(late_after_stop)).await
                            {
                                return StepFlow::DropStream;
                            }
                            return StepFlow::Stopped;
                        }
                        res = &mut rx => {
                            break res.unwrap_or_default();
                        }
                    }
                };
                lock(&recorder.input_answers).push(answer.clone());
                if let Some(handler) = on_answer {
                    let events = handler(answer);
                    if !send_events(tx, events).await {
                        return StepFlow::DropStream;
                    }
                }
            }
        }
    }
    StepFlow::Continue
}

#[allow(clippy::too_many_arguments)]
async fn await_reactive(
    mut fut: Pin<&mut (impl std::future::Future<Output = ()> + Send)>,
    tx: &mpsc::Sender<Result<AgentEvent, HarnessError>>,
    controls: &mut RunControls,
    recorder: &Arc<Recorder>,
    on_steer: &mut Option<SteerHandler>,
    on_stop_turn: &mut Option<StopHandler>,
    on_interrupt: &mut Option<InterruptHandler>,
    late_after_stop: &mut Vec<AgentEvent>,
    pending_steer_scripts: &mut VecDeque<TurnScript>,
) -> StepFlow {
    let mut steering_open = true;
    loop {
        let has_stop = on_stop_turn.is_some() || !late_after_stop.is_empty();
        tokio::select! {
            biased;
            _ = controls.interrupt.cancelled() => {
                if let Some(handler) = on_interrupt.take() {
                    let _ = send_events(tx, handler()).await;
                }
                return StepFlow::Interrupted;
            }
            target_gen = controls.turn.stop_requested_for(), if has_stop => {
                if let Some(handler) = on_stop_turn.as_mut() {
                    if !send_events(tx, handler(target_gen)).await {
                        return StepFlow::DropStream;
                    }
                }
                if !late_after_stop.is_empty()
                    && !send_events(tx, std::mem::take(late_after_stop)).await
                {
                    return StepFlow::DropStream;
                }
                return StepFlow::Stopped;
            }
            maybe_steer = controls.steering.recv(), if steering_open => {
                match maybe_steer {
                    Some(steer) => {
                        lock(&recorder.steers).push(RecordedSteer::from(&steer));
                        if let Some(handler) = on_steer.as_mut() {
                            pending_steer_scripts.push_back(handler(&steer));
                        }
                    }
                    None => {
                        steering_open = false;
                    }
                }
            }
            () = &mut fut => {
                return StepFlow::Continue;
            }
        }
    }
}

#[async_trait]
impl Harness for ScriptedHarness {
    fn id(&self) -> HarnessId {
        self.caps.id
    }

    fn display_name(&self) -> &str {
        self.caps.display_name
    }

    fn supports_steering(&self) -> bool {
        self.caps.supports_steering
    }

    fn steering_mode(&self) -> SteeringMode {
        self.caps.steering_mode
    }

    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        self.caps.reasoning_levels
    }

    fn deterministic_turn_end(&self) -> bool {
        self.caps.deterministic_turn_end
    }

    fn authoritative_prompt_end(&self) -> bool {
        self.caps.authoritative_prompt_end
    }

    fn wakes_on_background(&self) -> bool {
        self.caps.wakes_on_background
    }

    fn stops_when_idle(&self) -> bool {
        self.caps.stops_when_idle
    }

    fn stops_turn_in_place(&self) -> bool {
        self.caps.stops_turn_in_place
    }

    fn steer_stops_tool(&self) -> bool {
        self.caps.steer_stops_tool
    }

    fn reconfigures_in_place(&self, live: &RunRequest, next: &RunRequest) -> bool {
        self.caps.reconfigures_in_place && live.cwd == next.cwd
    }

    fn access_modes(&self) -> &[AccessMode] {
        self.caps.access_modes
    }

    fn supports_plan(&self) -> bool {
        self.caps.supports_plan
    }

    fn prewarms(&self) -> bool {
        self.caps.prewarms
    }

    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(lock(&self.models).clone())
    }

    async fn run(
        &self,
        request: RunRequest,
        mut controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        let index = self.run_counter.fetch_add(1, Ordering::SeqCst);
        lock(&self.recorder.requests).push(request.clone());
        lock(&self.recorder.access_modes).push(request.effective_access());

        let script = lock(&self.turns).pop_front().unwrap_or_else(|| {
            if let Some(factory) = lock(&self.default_turn).clone() {
                factory(&request, index)
            } else {
                TurnScript::completed(
                    self.caps.id,
                    format!("scripted-session-{index}"),
                    format!("ok: {}", request.prompt),
                )
            }
        });

        if request.resume.is_some()
            && let Some(msg) = script.fail_resume_unrestorable
        {
            return Err(HarnessError::Protocol(msg));
        }

        let (tx, rx) = mpsc::channel::<Result<AgentEvent, HarnessError>>(64);
        let recorder = self.recorder.clone();
        let turn_token = TurnActivityToken::acquire(recorder.clone());
        let driver_token = turn_token.clone();
        let driver_recorder = recorder.clone();
        let driver = tokio::spawn(async move {
            run_turn_script(script, &tx, &mut controls, &driver_recorder, &driver_token).await;
        });

        let inner = tokio_stream_from_rx(rx).boxed();
        Ok(TrackedStream {
            inner,
            driver: Some(driver),
            recorder,
            turn_token,
        }
        .boxed())
    }
}

fn tokio_stream_from_rx<T: Send + 'static>(
    rx: mpsc::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cielon_proto::{SandboxLevel, ToolCall};
    use tokio::sync::oneshot;

    fn sample_request(prompt: &str) -> RunRequest {
        RunRequest {
            prompt: prompt.into(),
            harness: None,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: "/tmp".into(),
            sandbox: SandboxLevel::WorkspaceWrite,
            auto_approve: false,
            access: AccessMode::Supervised,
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
        }
    }

    fn make_controls(
        input_reply: Option<Vec<UserInputAnswer>>,
    ) -> (
        RunControls,
        mpsc::Sender<SteerMessage>,
        crate::CancellationToken,
        crate::TurnControl,
    ) {
        let (steer_tx, steer_rx) = mpsc::channel(8);
        let interrupt = crate::CancellationToken::new();
        let turn = crate::TurnControl::default();
        let reply = Arc::new(Mutex::new(input_reply));
        let controls = RunControls {
            realtime: None,
            execution_lease: None,
            request_input: Box::new(move |_qs| {
                let (tx, rx) = oneshot::channel();
                let answers = lock(&reply).take().unwrap_or_default();
                let _ = tx.send(answers);
                rx
            }),
            steering: steer_rx,
            interrupt: interrupt.clone(),
            turn: turn.clone(),
        };
        (controls, steer_tx, interrupt, turn)
    }

    #[test]
    fn capability_presets_match_real_harnesses() {
        let claude = ScriptedHarness::as_claude();
        assert_eq!(claude.id(), HarnessId::ClaudeCode);
        assert!(claude.supports_steering());
        assert!(claude.deterministic_turn_end());
        assert!(claude.wakes_on_background());
        assert!(claude.stops_when_idle());
        assert!(claude.stops_turn_in_place());
        assert!(claude.steer_stops_tool());
        assert!(claude.supports_plan());
        assert_eq!(claude.access_modes(), &AccessMode::WITH_AUTO);

        let codex = ScriptedHarness::as_codex();
        assert_eq!(codex.id(), HarnessId::Codex);
        assert!(codex.deterministic_turn_end());
        assert!(codex.stops_turn_in_place());
        assert!(!codex.wakes_on_background());
        assert!(codex.supports_plan());
        assert_eq!(codex.access_modes(), &AccessMode::WITH_AUTO);

        let grok = ScriptedHarness::as_acp_grok();
        assert_eq!(grok.id(), HarnessId::Grok);
        assert!(!grok.deterministic_turn_end());
        assert!(grok.authoritative_prompt_end());
        assert!(grok.stops_turn_in_place());
        assert_eq!(grok.access_modes(), &[AccessMode::Auto, AccessMode::FullAccess]);

        let agy = ScriptedHarness::as_acp_antigravity();
        assert_eq!(agy.id(), HarnessId::Antigravity);
        assert!(!agy.deterministic_turn_end());
        assert!(agy.authoritative_prompt_end());
        assert_eq!(agy.access_modes(), &AccessMode::WITH_AUTO);

        let opencode = ScriptedHarness::as_opencode();
        assert_eq!(opencode.id(), HarnessId::Opencode);
        assert!(opencode.deterministic_turn_end());
        assert!(opencode.supports_plan());
        assert_eq!(opencode.access_modes(), &AccessMode::ALL);

        let pi = ScriptedHarness::as_pi();
        assert_eq!(pi.id(), HarnessId::Pi);
        assert!(pi.deterministic_turn_end());
        assert!(!pi.stops_turn_in_place());
        assert_eq!(pi.access_modes(), &[AccessMode::FullAccess]);

        let omp = ScriptedHarness::as_omp();
        assert_eq!(omp.id(), HarnessId::Omp);
        assert!(omp.deterministic_turn_end());
        assert!(!omp.stops_turn_in_place());
        assert_eq!(omp.access_modes(), &[AccessMode::FullAccess]);

        let muse = ScriptedHarness::as_muse();
        assert_eq!(muse.id(), HarnessId::Muse);
        assert!(muse.wakes_on_background());
        assert!(muse.stops_turn_in_place());
        assert_eq!(
            muse.access_modes(),
            &[AccessMode::Supervised, AccessMode::FullAccess]
        );
    }

    #[tokio::test]
    async fn gate_emit_subagent_and_recorder_work() {
        let gate = Gate::new();
        let harness = ScriptedHarness::as_claude().push_turn(
            TurnScript::new()
                .emit_text("before")
                .wait_for_gate(gate.clone())
                .emit_subagent(
                    "call-sub-1",
                    AgentEvent::ToolCall {
                        id: "inner-1".into(),
                        call: ToolCall::ReadFile {
                            path: "README.md".into(),
                        },
                    },
                )
                .emit_done(DoneStatus::Completed),
        );

        let (controls, _steer_tx, _interrupt, _turn) = make_controls(None);
        let mut req = sample_request("hello");
        req.access = AccessMode::AutoAcceptEdits;
        let mut stream = harness.run(req, controls).await.unwrap();

        assert_eq!(harness.captured_requests().len(), 1);
        assert_eq!(harness.observed_access_modes(), vec![AccessMode::AutoAcceptEdits]);
        assert_eq!(harness.active_turn_count(), 1);
        assert_eq!(harness.disposed_count(), 0);

        let first = stream.next().await.unwrap().unwrap();
        assert!(matches!(first, AgentEvent::TextDelta { ref text } if text == "before"));

        gate.wait_entered().await;
        assert_eq!(gate.entered_count(), 1);
        gate.open();

        let sub = stream.next().await.unwrap().unwrap();
        assert!(matches!(
            sub,
            AgentEvent::Subagent {
                ref parent_tool_use_id,
                ..
            } if parent_tool_use_id == "call-sub-1"
        ));
        let done = stream.next().await.unwrap().unwrap();
        assert!(matches!(
            done,
            AgentEvent::Done {
                status: DoneStatus::Completed,
                ..
            }
        ));
        assert!(stream.next().await.is_none());
        assert_eq!(harness.active_turn_count(), 0);
        drop(stream);
        assert_eq!(harness.disposed_count(), 1);
    }

    #[tokio::test]
    async fn emit_err_drop_without_done_and_fail_resume_unrestorable() {
        let harness = ScriptedHarness::as_codex()
            .push_turn(TurnScript::new().emit_err(HarnessError::Protocol("boom".into())))
            .push_turn(TurnScript::new().emit_text("partial").drop_stream_without_done())
            .push_turn(TurnScript::new().fail_resume_unrestorable("session_not_found"));

        let (controls, _, _, _) = make_controls(None);
        let mut s1 = harness.run(sample_request("one"), controls).await.unwrap();
        let err = s1.next().await.unwrap().unwrap_err();
        assert!(err.to_string().contains("boom"));
        drop(s1);

        let (controls, _, _, _) = make_controls(None);
        let mut s2 = harness.run(sample_request("two"), controls).await.unwrap();
        assert!(matches!(
            s2.next().await.unwrap().unwrap(),
            AgentEvent::TextDelta { ref text } if text == "partial"
        ));
        assert!(s2.next().await.is_none());
        drop(s2);

        let (controls, _, _, _) = make_controls(None);
        let mut resume_req = sample_request("three");
        resume_req.resume = Some("stale-session-id".into());
        let res = harness.run(resume_req, controls).await;
        let err = res.err().expect("resume must fail");
        assert!(err.to_string().contains("session_not_found"));
        assert_eq!(harness.disposed_count(), 2);
    }

    #[tokio::test]
    async fn hang_forever_on_interrupt_on_stop_turn_late_after_stop_and_on_steer() {
        let gate = Gate::new();
        let harness = ScriptedHarness::as_claude()
            .push_turn(
                TurnScript::new()
                    .hang_forever()
                    .on_interrupt(|| {
                        vec![AgentEvent::Done {
                            status: DoneStatus::Interrupted,
                            result: None,
                            error: None,
                            session_id: None,
                        }]
                    }),
            )
            .push_turn(
                TurnScript::new()
                    .wait_for_gate(gate.clone())
                    .on_stop_turn(|_| {
                        vec![AgentEvent::Done {
                            status: DoneStatus::Interrupted,
                            result: None,
                            error: None,
                            session_id: None,
                        }]
                    })
                    .emit_late_after_stop(AgentEvent::TextDelta {
                        text: "late-token".into(),
                    })
                    .on_steer(|steer| {
                        TurnScript::new()
                            .emit_text(format!("steered: {}", steer.prompt))
                            .emit_done(DoneStatus::Completed)
                    }),
            );

        // 1. hang_forever + on_interrupt
        let (controls, _, interrupt, _) = make_controls(None);
        let mut s1 = harness.run(sample_request("hang"), controls).await.unwrap();
        assert_eq!(harness.active_turn_count(), 1);
        interrupt.cancel();
        let ev = s1.next().await.unwrap().unwrap();
        assert!(matches!(
            ev,
            AgentEvent::Done {
                status: DoneStatus::Interrupted,
                ..
            }
        ));
        assert!(s1.next().await.is_none());
        drop(s1);

        // 2. on_stop_turn + emit_late_after_stop + on_steer while parked
        let (controls, steer_tx, interrupt, turn) = make_controls(None);
        let mut s2 = harness.run(sample_request("work"), controls).await.unwrap();
        gate.wait_entered().await;
        turn.stop_turn();
        let ev1 = s2.next().await.unwrap().unwrap();
        assert!(matches!(
            ev1,
            AgentEvent::Done {
                status: DoneStatus::Interrupted,
                ..
            }
        ));
        let late = s2.next().await.unwrap().unwrap();
        assert!(matches!(late, AgentEvent::TextDelta { ref text } if text == "late-token"));

        steer_tx.send(SteerMessage::text("pivot")).await.unwrap();
        let steered = s2.next().await.unwrap().unwrap();
        assert!(matches!(steered, AgentEvent::TextDelta { ref text } if text == "steered: pivot"));
        let done = s2.next().await.unwrap().unwrap();
        assert!(matches!(
            done,
            AgentEvent::Done {
                status: DoneStatus::Completed,
                ..
            }
        ));
        assert_eq!(harness.captured_steers().len(), 1);
        assert_eq!(harness.captured_steers()[0].prompt, "pivot");
        interrupt.cancel();
        assert!(s2.next().await.is_none());
        drop(s2);
    }

    #[tokio::test]
    async fn request_input_and_spawn_background_primitives_work() {
        let wake_gate = Gate::new();
        let bg_task = BackgroundTask {
            id: "bg-1".into(),
            command: "cargo test".into(),
            description: Some("run test suite".into()),
            started_at: chrono::Utc::now(),
        };
        let question = UserInputQuestion {
            id: "q-1".into(),
            header: "Confirm".into(),
            question: "Proceed?".into(),
            options: vec!["Yes".into(), "No".into()],
            multi_select: false,
            prefill: None,
            multiline: false,
            note: None,
        };
        let harness = ScriptedHarness::as_claude().push_turn(
            TurnScript::new()
                .request_input_then(vec![question], |answers| {
                    let chosen = answers
                        .first()
                        .and_then(|a| a.labels.first())
                        .cloned()
                        .unwrap_or_default();
                    vec![AgentEvent::TextDelta {
                        text: format!("choice={chosen}"),
                    }]
                })
                .spawn_background_waking_on(vec![bg_task], wake_gate.clone())
                .emit_done(DoneStatus::Completed),
        );

        let (controls, _, _, turn) = make_controls(Some(vec![UserInputAnswer {
            question_id: "q-1".into(),
            labels: vec!["Yes".into()],
        }]));
        let mut wake_rx = turn.watch_wakes();
        let mut stream = harness.run(sample_request("ask+bg"), controls).await.unwrap();

        let text = stream.next().await.unwrap().unwrap();
        assert!(matches!(text, AgentEvent::TextDelta { ref text } if text == "choice=Yes"));
        let done = stream.next().await.unwrap().unwrap();
        assert!(matches!(
            done,
            AgentEvent::Done {
                status: DoneStatus::Completed,
                ..
            }
        ));
        assert!(turn.background_live());
        assert_eq!(harness.captured_input_answers().len(), 1);

        wake_gate.wait_entered().await;
        wake_gate.open();
        wake_rx.changed().await.unwrap();
        assert!(!turn.background_live());
    }
}
