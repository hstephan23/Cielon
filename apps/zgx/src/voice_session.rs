use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use futures::stream::BoxStream;
use serde_json::{Value as Json, json};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use zeron_orb::{OrbAnimator, OrbSize, OrbState, engine::Frame};
use zeron_proto::{AccessMode, ChatConfig, HarnessId, SandboxLevel, voice::*};
use zeron_voice_session::{VoiceControlTransport, VoiceMediaEndpoint, VoiceView};
use zgx_desktop::{TaskSpawner, WindowContext};
use zgx_script::{ScriptHost, Shared, Value};

use crate::{
    engine::{self, rpc::Rpc},
    plugins::{json_value, value_json},
};

const ORB_MIN_ALPHA: f32 = 0.02;
const ORB_TRANSITION: Duration = Duration::from_millis(300);
const SHUTDOWN_WAIT: Duration = Duration::from_millis(450);

static VOICE_LIVE: AtomicBool = AtomicBool::new(false);
static LIVE_COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static ACTIVE_SESSIONS: OnceLock<Mutex<HashMap<u64, ActiveSession>>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    static TEST_VOICE_LIVE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

struct ActiveSession {
    cancel: CancellationToken,
    done: Arc<Notify>,
    finished: Arc<AtomicBool>,
    stop_notify: Arc<StopTracker>,
}

#[derive(Default)]
struct StopTracker {
    has_lease: AtomicBool,
    stop_finished: AtomicBool,
    notify: Notify,
}

impl StopTracker {
    fn mark_leased(&self) {
        self.has_lease.store(true, Ordering::Release);
    }

    fn mark_stop_finished(&self) {
        self.stop_finished.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    async fn wait_for_stop(&self) {
        if !self.has_lease.load(Ordering::Acquire) {
            return;
        }
        while !self.stop_finished.load(Ordering::Acquire) {
            let notified = self.notify.notified();
            if self.stop_finished.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }
}

fn active_sessions() -> &'static Mutex<HashMap<u64, ActiveSession>> {
    ACTIVE_SESSIONS.get_or_init(Default::default)
}

fn tokio_rt() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("zeron-voice-session")
            .enable_all()
            .build()
            .expect("the voice session runtime")
    })
}

pub(crate) fn is_live() -> bool {
    #[cfg(test)]
    if let Some(live) = TEST_VOICE_LIVE.with(std::cell::Cell::get) {
        return live;
    }
    VOICE_LIVE.load(Ordering::Acquire)
}

fn increment_live() {
    LIVE_COUNT.fetch_add(1, Ordering::AcqRel);
    VOICE_LIVE.store(true, Ordering::Release);
}

fn decrement_live() {
    let mut cur = LIVE_COUNT.load(Ordering::Acquire);
    let prev = loop {
        let next = cur.saturating_sub(1);
        match LIVE_COUNT.compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(p) => break p,
            Err(actual) => cur = actual,
        }
    };
    if prev <= 1 {
        VOICE_LIVE.store(false, Ordering::Release);
    }
}

pub(crate) fn shutdown_all() {
    let sessions: Vec<ActiveSession> = {
        let Some(registry) = ACTIVE_SESSIONS.get() else {
            LIVE_COUNT.store(0, Ordering::Release);
            VOICE_LIVE.store(false, Ordering::Release);
            return;
        };
        let mut guard = registry.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().map(|(_, s)| s).collect()
    };
    LIVE_COUNT.store(0, Ordering::Release);
    VOICE_LIVE.store(false, Ordering::Release);
    if sessions.is_empty() {
        return;
    }
    for session in &sessions {
        session.cancel.cancel();
    }
    if let Some(rt) = RUNTIME.get() {
        let _ = rt.block_on(tokio::time::timeout(SHUTDOWN_WAIT, async move {
            let waits = sessions.into_iter().map(|session| async move {
                while !session.finished.load(Ordering::Acquire) {
                    let notified = session.done.notified();
                    if session.finished.load(Ordering::Acquire) {
                        break;
                    }
                    notified.await;
                }
                session.stop_notify.wait_for_stop().await;
            });
            futures::future::join_all(waits).await;
        }));
    }
}

// ---------------------------------------------------------------------------
// macOS microphone permission gate wrapping DesktopMedia
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn zeron_microphone_permission() -> i32;
    fn zeron_request_microphone_then(
        done: extern "C" fn(*mut std::ffi::c_void, i32),
        context: *mut std::ffi::c_void,
    );
}

async fn check_microphone_permission() -> Result<(), VoiceRejection> {
    #[cfg(target_os = "macos")]
    {
        let rx = match unsafe { zeron_microphone_permission() } {
            1 => return Ok(()),
            0 => {
                extern "C" fn answered(context: *mut std::ffi::c_void, granted: i32) {
                    let tx = unsafe { Box::from_raw(context.cast::<oneshot::Sender<bool>>()) };
                    let _ = tx.send(granted != 0);
                }
                let (tx, rx) = oneshot::channel::<bool>();
                let context = Box::into_raw(Box::new(tx)).cast();
                unsafe { zeron_request_microphone_then(answered, context) };
                rx
            }
            -2 => return Err(VoiceRejection::MicrophoneMetadataMissing),
            -1 => return Err(VoiceRejection::MicrophonePermissionDenied),
            _ => return Err(VoiceRejection::DeviceUnavailable),
        };
        match rx.await {
            Ok(true) => Ok(()),
            Ok(false) => Err(VoiceRejection::MicrophonePermissionDenied),
            Err(_) => Err(VoiceRejection::DeviceUnavailable),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

struct PermittedDesktopMedia(zeron_voice_media::DesktopMedia);

#[async_trait]
impl VoiceMediaEndpoint for PermittedDesktopMedia {
    async fn prepare(&self) -> Result<(), VoiceRejection> {
        check_microphone_permission().await?;
        self.0.prepare().await
    }

    async fn offer(&self) -> Result<remote::Sdp, VoiceRejection> {
        self.0.offer().await
    }

    async fn apply_answer(&self, answer: remote::Sdp) -> Result<(), VoiceRejection> {
        self.0.apply_answer(answer).await
    }

    async fn set_muted(&self, muted: bool) -> Result<(), VoiceRejection> {
        self.0.set_muted(muted).await
    }

    async fn levels(&self) -> Result<(u16, u16), VoiceRejection> {
        self.0.levels().await
    }

    fn close(&self) {
        self.0.close();
    }
}

struct TrackedControlTransport {
    inner: Arc<dyn VoiceControlTransport>,
    tracker: Arc<StopTracker>,
}

#[async_trait]
impl VoiceControlTransport for TrackedControlTransport {
    async fn call(
        &self,
        method: &str,
        payload: Json,
        seconds: u64,
    ) -> Result<Json, VoiceRejection> {
        let result = self.inner.call(method, payload, seconds).await;
        if method == zeron_rpc::methods::PREPARE_VOICE_V2 && result.is_ok() {
            self.tracker.mark_leased();
        } else if method == zeron_rpc::methods::STOP_VOICE_V2 {
            self.tracker.mark_stop_finished();
        }
        result
    }

    async fn own(
        &self,
        lease: &remote::Lease,
    ) -> Result<BoxStream<'static, Result<VoiceEvent, VoiceRejection>>, VoiceRejection> {
        self.inner.own(lease).await
    }
}

// ---------------------------------------------------------------------------
// Per-slot Orb renderer
// ---------------------------------------------------------------------------

struct OrbSlot {
    animator: OrbAnimator,
    frame: Frame,
}

impl OrbSlot {
    fn new(size: OrbSize) -> Self {
        Self {
            animator: OrbAnimator::new(OrbState::Breathing, size).with_transition(ORB_TRANSITION),
            frame: Frame::new(),
        }
    }

    fn sync_state(&mut self, state: OrbState) {
        self.animator.set_state(state, &self.frame);
    }

    fn sync_levels(&mut self, mic: f32, speaker: f32, now: Instant) {
        self.animator.set_audio_levels(mic, speaker, now);
    }

    fn render(
        &mut self,
        size: OrbSize,
        state: OrbState,
        mic: f32,
        speaker: f32,
        animating: bool,
        reduced: bool,
        now: Instant,
    ) -> OrbFrameData {
        self.animator.set_size(size);
        self.animator.set_state(state, &self.frame);
        self.animator.set_audio_levels(mic, speaker, now);
        self.animator.tick(now, animating && !reduced, reduced);
        self.animator.draw(&mut self.frame);
        let r_min = self.animator.r_min();
        let mut lines = Vec::with_capacity(self.frame.lines.len() * 7);
        for l in self.frame.lines.iter().filter(|l| l.a >= ORB_MIN_ALPHA) {
            lines.extend_from_slice(&[
                l.x1,
                l.y1,
                l.x2,
                l.y2,
                l.w,
                l.white.clamp(0.0, 1.0),
                l.a.clamp(0.0, 1.0),
            ]);
        }
        let mut dots = Vec::with_capacity(self.frame.dots.len() * 5);
        for d in self.frame.dots.iter().filter(|d| d.a >= ORB_MIN_ALPHA) {
            dots.extend_from_slice(&[
                d.x,
                d.y,
                d.r.max(r_min),
                d.white.clamp(0.0, 1.0),
                d.a.clamp(0.0, 1.0),
            ]);
        }
        OrbFrameData {
            size: self.animator.pixels(),
            r_min,
            lines,
            dots,
        }
    }
}

struct OrbFrameData {
    size: f32,
    r_min: f32,
    lines: Vec<f32>,
    dots: Vec<f32>,
}

impl OrbFrameData {
    fn to_value(&self) -> Value {
        let lines: Vec<Value> = self.lines.iter().map(|v| Value::Num(f64::from(*v))).collect();
        let dots: Vec<Value> = self.dots.iter().map(|v| Value::Num(f64::from(*v))).collect();
        Value::record([
            ("size", Value::Num(f64::from(self.size))),
            ("rMin", Value::Num(f64::from(self.r_min))),
            ("lines", Value::List(lines.into())),
            ("dots", Value::List(dots.into())),
        ])
    }
}

struct OrbSlots {
    stage: OrbSlot,
    footer: OrbSlot,
    composer: OrbSlot,
}

impl Default for OrbSlots {
    fn default() -> Self {
        Self {
            stage: OrbSlot::new(OrbSize::Hero),
            footer: OrbSlot::new(OrbSize::Avatar),
            composer: OrbSlot::new(OrbSize::Inline),
        }
    }
}

impl OrbSlots {
    fn slot_mut(&mut self, name: &str) -> &mut OrbSlot {
        match name {
            "stage" => &mut self.stage,
            "composer" => &mut self.composer,
            _ => &mut self.footer,
        }
    }

    fn sync_all(&mut self, state: OrbState, mic: f32, speaker: f32, now: Instant) {
        for slot in [&mut self.stage, &mut self.footer, &mut self.composer] {
            slot.sync_state(state);
            slot.sync_levels(mic, speaker, now);
        }
    }
}

fn parse_orb_size(name: &str) -> OrbSize {
    match name {
        "inline" => OrbSize::Inline,
        "avatar" => OrbSize::Avatar,
        "large" => OrbSize::Large,
        "hero" => OrbSize::Hero,
        _ => OrbSize::Avatar,
    }
}

// ---------------------------------------------------------------------------
// Core voice state machine & JSON projection
// ---------------------------------------------------------------------------

fn default_voices() -> Vec<String> {
    DEFAULT_VOICES.iter().map(|v| (*v).to_owned()).collect()
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn quantize_level(level: f32) -> f64 {
    (f64::from(level.clamp(0.0, 1.0)) * 500.0).round() / 500.0
}

fn phase_is_live(phase: VoicePhase) -> bool {
    matches!(phase, VoicePhase::Checking) || phase.replaces_composer()
}

fn parse_chat_config(raw: Option<&Json>) -> ChatConfig {
    let default_config = || ChatConfig {
        harness: HarnessId::Codex,
        model: None,
        reasoning: None,
        unrecognized_reasoning: None,
        model_options: Default::default(),
        sandbox: SandboxLevel::WorkspaceWrite,
        unrecognized_sandbox: None,
        access: AccessMode::default(),
        plan: false,
    };
    let Some(obj) = raw.and_then(Json::as_object) else {
        return default_config();
    };
    if let Some(harness) = obj.get("harness").and_then(Json::as_str).filter(|s| !s.is_empty())
        && harness != HarnessId::Codex.as_str()
    {
        return default_config();
    }
    let mut normalized = serde_json::Map::new();
    normalized.insert("harness".into(), json!(HarnessId::Codex.as_str()));
    let model = obj
        .get("model")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Json::Null);
    normalized.insert("model".into(), model);
    let reasoning = obj
        .get("reasoning")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Json::Null);
    normalized.insert("reasoning".into(), reasoning);
    let sandbox = obj
        .get("sandbox")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace-write");
    normalized.insert("sandbox".into(), json!(sandbox));
    if let Some(access) = obj.get("access").filter(|v| !v.is_null())
        && serde_json::from_value::<AccessMode>(access.clone()).is_ok()
    {
        normalized.insert("access".into(), access.clone());
    }
    if let Some(plan) = obj.get("plan").and_then(Json::as_bool) {
        normalized.insert("plan".into(), json!(plan));
    }
    if let Some(options) = obj.get("modelOptions").and_then(Json::as_object) {
        normalized.insert("modelOptions".into(), Json::Object(options.clone()));
    }
    serde_json::from_value(Json::Object(normalized)).unwrap_or_else(|_| default_config())
}

fn codex_ready_from_harnesses(list: &[Json]) -> bool {
    list.iter().any(|d| {
        d["id"].as_str() == Some(HarnessId::Codex.as_str())
            && d["installed"].as_bool().unwrap_or(true)
            && d["enabled"].as_bool().unwrap_or(true)
    })
}

struct VoiceCore {
    view: VoiceView,
    stage_open: bool,
    host_device_id: Option<String>,
    host_name: Option<String>,
    voices: Vec<String>,
    active_since: Option<Instant>,
    active_since_ms: Option<u64>,
    reason: Option<VoiceRejection>,
    codex_ready: Option<bool>,
    cued: bool,
    orbs: OrbSlots,
    last_voice_json: Option<Json>,
    last_levels: Option<(f64, f64)>,
}

impl Default for VoiceCore {
    fn default() -> Self {
        Self {
            view: VoiceView::default(),
            stage_open: false,
            host_device_id: None,
            host_name: None,
            voices: default_voices(),
            active_since: None,
            active_since_ms: None,
            reason: None,
            codex_ready: None,
            cued: false,
            orbs: OrbSlots::default(),
            last_voice_json: None,
            last_levels: None,
        }
    }
}

impl VoiceCore {
    fn is_live(&self) -> bool {
        phase_is_live(self.view.phase)
    }

    fn end_sounds(&self) -> bool {
        self.cued && (self.active_since.is_some() || self.reason.is_none())
    }

    fn begin_call(
        &mut self,
        host_device_id: Option<String>,
        host_name: Option<String>,
        open_stage: bool,
        now: Instant,
    ) {
        self.view = VoiceView::new();
        self.reason = None;
        self.active_since = None;
        self.active_since_ms = None;
        self.host_device_id = host_device_id;
        self.host_name = host_name;
        self.stage_open = open_stage;
        self.cued = true;
        self.orbs.sync_all(self.view.orb_state(), 0.0, 0.0, now);
    }

    /// Resets active session fields and returns `true` if the end chime should play.
    fn reset_session(
        &mut self,
        phase: VoicePhase,
        reason: Option<VoiceRejection>,
        clear_host: bool,
        now: Instant,
    ) -> bool {
        self.reason = reason;
        let play_end = self.end_sounds();
        self.cued = false;
        self.view = VoiceView::default();
        self.view.phase = phase;
        self.stage_open = false;
        self.active_since = None;
        self.active_since_ms = None;
        if clear_host {
            self.host_device_id = None;
            self.host_name = None;
        }
        self.orbs.sync_all(self.view.orb_state(), 0.0, 0.0, now);
        play_end
    }

    fn set_stage_open(&mut self, open: bool) -> bool {
        let next = open && self.is_live();
        if self.stage_open != next {
            self.stage_open = next;
            true
        } else {
            false
        }
    }

    fn set_muted(&mut self, muted: bool, now: Instant) -> bool {
        if !self.is_live() {
            return false;
        }
        let changed = self.view.set_muted(muted);
        if changed {
            self.orbs.sync_all(
                self.view.orb_state(),
                self.effective_mic_level(),
                self.effective_speaker_level(),
                now,
            );
        }
        changed
    }

    fn dismiss_error(&mut self) -> bool {
        if self.reason.take().is_some() {
            if self.view.phase == VoicePhase::Failed {
                self.view.phase = VoicePhase::Closed;
                self.host_device_id = None;
                self.host_name = None;
            }
            true
        } else {
            false
        }
    }

    /// Reduces an incoming `VoiceEvent`. Returns `(changed, should_play_end_chime)`.
    fn reduce_event(&mut self, event: VoiceEvent, now: Instant, now_ms: u64) -> (bool, bool) {
        let closed_reason = match &event {
            VoiceEvent::Closed { reason, .. } => Some(*reason),
            _ => None,
        };
        let snapshot_voices = match &event {
            VoiceEvent::Snapshot { snapshot } if !snapshot.voices.is_empty() => {
                Some(snapshot.voices.clone())
            }
            _ => None,
        };
        let snapshot_reason = match &event {
            VoiceEvent::Snapshot { snapshot } => snapshot.reason,
            _ => None,
        };
        if !self.view.reduce(event, now) {
            return (false, false);
        }
        if let Some(voices) = snapshot_voices {
            self.voices = voices;
        }
        if let Some(reason) = snapshot_reason {
            self.reason = Some(reason);
        }
        if self.view.phase == VoicePhase::Active && self.active_since.is_none() {
            self.active_since = Some(now);
            self.active_since_ms = Some(now_ms);
        }
        if let Some(reason) = closed_reason {
            let phase = if reason.is_some() {
                VoicePhase::Failed
            } else {
                VoicePhase::Closed
            };
            let play_end = self.reset_session(phase, reason, reason.is_none(), now);
            return (true, play_end);
        }
        self.orbs.sync_all(
            self.view.orb_state(),
            self.effective_mic_level(),
            self.effective_speaker_level(),
            now,
        );
        (true, false)
    }

    /// Handles completion of `zeron_voice_session::run`. Returns `true` if the end chime should play.
    fn finish(&mut self, result: Result<(), VoiceRejection>, now: Instant) -> bool {
        let (phase, reason, clear_host) = match result {
            Ok(()) if self.view.phase == VoicePhase::Failed => {
                (VoicePhase::Failed, self.reason, false)
            }
            Ok(()) => (VoicePhase::Closed, None, true),
            Err(reason) => (VoicePhase::Failed, Some(reason), false),
        };
        self.reset_session(phase, reason, clear_host, now)
    }

    fn effective_mic_level(&self) -> f32 {
        if self.is_live() {
            self.view.microphone_level()
        } else {
            0.0
        }
    }

    fn effective_speaker_level(&self) -> f32 {
        if self.is_live() {
            self.view.speaker_level()
        } else {
            0.0
        }
    }

    fn quantized_levels(&self) -> (f64, f64) {
        (
            quantize_level(self.effective_mic_level()),
            quantize_level(self.effective_speaker_level()),
        )
    }

    fn voice_json(&self) -> Json {
        json!({
            "phase": self.view.phase,
            "stageOpen": self.stage_open,
            "orb": self.view.orb_state().as_str(),
            "chatId": self.view.chat_id(),
            "hostDeviceId": self.host_device_id,
            "hostName": self.host_name,
            "work": self.view.work(),
            "muted": self.view.muted(),
            "speaking": self.view.playing(),
            "caption": self.view.caption(),
            "captionRole": self.view.caption_role(),
            "captionItem": self.view.caption_item(),
            "voices": self.voices,
            "activeSinceMs": self.active_since_ms,
            "reason": self.reason,
            "codexReady": self.codex_ready,
        })
    }

    fn levels_json(&self) -> Json {
        let (mic, speaker) = self.quantized_levels();
        json!({
            "mic": mic,
            "speaker": speaker,
        })
    }

    fn render_orb_frame(
        &mut self,
        slot: &str,
        size: &str,
        animating: bool,
        reduced: bool,
        now: Instant,
    ) -> OrbFrameData {
        let state = self.view.orb_state();
        let mic = self.effective_mic_level();
        let speaker = self.effective_speaker_level();
        let orb_size = parse_orb_size(size);
        self.orbs
            .slot_mut(slot)
            .render(orb_size, state, mic, speaker, animating, reduced, now)
    }
}

// ---------------------------------------------------------------------------
// Window-bound VoiceController
// ---------------------------------------------------------------------------

struct ActiveCall {
    cancel: CancellationToken,
    mute_tx: watch::Sender<bool>,
    rpc: Option<Rpc>,
}

struct VoiceController {
    core: RefCell<VoiceCore>,
    active: RefCell<Option<ActiveCall>>,
    epoch: RefCell<u64>,
    counted_live: RefCell<bool>,
    codex_rpc: RefCell<Option<Rpc>>,
    codex_check_gen: RefCell<u64>,
    codex_checking: RefCell<bool>,
    voice_shared: Shared,
    levels_shared: Shared,
    tasks: TaskSpawner,
}

impl Drop for VoiceController {
    fn drop(&mut self) {
        self.cancel_active_handle();
        if *self.counted_live.borrow() {
            *self.counted_live.borrow_mut() = false;
            decrement_live();
        }
    }
}

impl VoiceController {
    fn new(tasks: TaskSpawner, host: &ScriptHost) -> Rc<Self> {
        let mut core = VoiceCore::default();
        let initial_voice = core.voice_json();
        let initial_levels = core.levels_json();
        core.last_voice_json = Some(initial_voice.clone());
        core.last_levels = Some(core.quantized_levels());
        Rc::new(Self {
            core: RefCell::new(core),
            active: RefCell::default(),
            epoch: RefCell::new(0),
            counted_live: RefCell::new(false),
            codex_rpc: RefCell::default(),
            codex_check_gen: RefCell::new(0),
            codex_checking: RefCell::new(false),
            voice_shared: host.shared("voice", json_value(&initial_voice)),
            levels_shared: host.shared("voice_levels", json_value(&initial_levels)),
            tasks,
        })
    }

    fn sync_live_flag(&self) {
        let live = self.core.borrow().is_live();
        let mut counted = self.counted_live.borrow_mut();
        if live && !*counted {
            *counted = true;
            increment_live();
        } else if !live && *counted {
            *counted = false;
            decrement_live();
        }
    }

    fn publish(&self) {
        self.sync_live_flag();
        let (voice_next, levels_next) = {
            let mut core = self.core.borrow_mut();
            let v_json = core.voice_json();
            let voice_next = if core.last_voice_json.as_ref() != Some(&v_json) {
                core.last_voice_json = Some(v_json.clone());
                Some(v_json)
            } else {
                None
            };
            let levels = core.quantized_levels();
            let levels_next = if core.last_levels != Some(levels) {
                core.last_levels = Some(levels);
                Some(json!({ "mic": levels.0, "speaker": levels.1 }))
            } else {
                None
            };
            (voice_next, levels_next)
        };
        if let Some(v) = voice_next {
            self.voice_shared.set(json_value(&v));
        }
        if let Some(l) = levels_next {
            self.levels_shared.set(json_value(&l));
        }
    }

    fn cancel_active_handle(&self) {
        if let Some(call) = self.active.borrow_mut().take() {
            call.cancel.cancel();
        }
    }

    fn next_epoch(&self) -> u64 {
        let mut epoch = self.epoch.borrow_mut();
        *epoch = epoch.wrapping_add(1);
        *epoch
    }

    fn cancel(&self) {
        self.next_epoch();
        self.cancel_active_handle();
        let play_end = self
            .core
            .borrow_mut()
            .reset_session(VoicePhase::Closed, None, true, Instant::now());
        if play_end {
            crate::settings::play_sound("voice/end");
        }
        self.publish();
    }

    fn start(self: &Rc<Self>, args: &Json) {
        crate::dictation::cancel_active();
        self.cancel();

        let requested_host_id = args["hostDeviceId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let requested_host_name = args["hostName"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let voice = args["voice"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let config = parse_chat_config(args.get("config"));
        let open_stage = args["stageOpen"].as_bool().unwrap_or(true);

        let local_id = crate::sessions::local_device_id();
        let resolved_host_id = requested_host_id.or(local_id.clone());
        let resolved_host_name = requested_host_name.or_else(|| {
            resolved_host_id
                .as_deref()
                .and_then(crate::sessions::device_name)
                .or_else(|| {
                    if resolved_host_id.is_none() || resolved_host_id == local_id {
                        Some("This device".into())
                    } else {
                        None
                    }
                })
        });

        let Some((port, data_dir, token_file)) = engine::get().ipc_target() else {
            self.core.borrow_mut().reset_session(
                VoicePhase::Failed,
                Some(VoiceRejection::Protocol),
                false,
                Instant::now(),
            );
            self.publish();
            return;
        };
        let call_rpc = engine::get().current();

        crate::settings::play_sound("voice/start");
        let epoch = self.next_epoch();
        self.core.borrow_mut().begin_call(
            resolved_host_id.clone(),
            resolved_host_name,
            open_stage,
            Instant::now(),
        );

        let cancel = CancellationToken::new();
        let (mute_tx, mute_rx) = watch::channel(false);
        let (event_tx, mut event_rx) = mpsc::channel::<VoiceEvent>(32);
        let (result_tx, result_rx) = oneshot::channel::<Result<(), VoiceRejection>>();
        let (host_tx, host_rx) = if resolved_host_id.is_none() {
            let (tx, rx) = oneshot::channel::<String>();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let done = Arc::new(Notify::new());
        let finished = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(StopTracker::default());
        {
            let mut registry = active_sessions().lock().unwrap_or_else(|e| e.into_inner());
            registry.insert(
                session_id,
                ActiveSession {
                    cancel: cancel.clone(),
                    done: done.clone(),
                    finished: finished.clone(),
                    stop_notify: stop_notify.clone(),
                },
            );
        }
        *self.active.borrow_mut() = Some(ActiveCall {
            cancel: cancel.clone(),
            mute_tx,
            rpc: call_rpc,
        });
        self.publish();

        let task_cancel = cancel.clone();
        let task_done = done.clone();
        let task_finished = finished.clone();
        let task_stop_notify = stop_notify.clone();
        tokio_rt().spawn(async move {
            let result = run_remote_call(
                port,
                data_dir,
                token_file,
                resolved_host_id,
                host_tx,
                config,
                voice,
                task_cancel,
                event_tx,
                mute_rx,
                task_stop_notify.clone(),
            )
            .await;
            task_finished.store(true, Ordering::Release);
            task_done.notify_waiters();
            let _ = result_tx.send(result);
            let _ = tokio::time::timeout(Duration::from_secs(2), task_stop_notify.wait_for_stop())
                .await;
            if let Some(registry) = ACTIVE_SESSIONS.get() {
                let mut guard = registry.lock().unwrap_or_else(|e| e.into_inner());
                guard.remove(&session_id);
            }
        });

        if let Some(host_rx) = host_rx {
            let weak = Rc::downgrade(self);
            self.tasks.spawn(async move {
                if let Ok(host_id) = host_rx.await
                    && let Some(this) = weak.upgrade()
                {
                    this.on_host_resolved(epoch, host_id);
                }
            });
        }

        let weak = Rc::downgrade(self);
        self.tasks.spawn(async move {
            while let Some(event) = event_rx.recv().await {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                if *this.epoch.borrow() != epoch {
                    break;
                }
                this.on_event(epoch, event);
            }
            let result = result_rx.await.unwrap_or(Err(VoiceRejection::Protocol));
            if let Some(this) = weak.upgrade() {
                this.on_finished(epoch, result);
            }
        });
    }

    fn on_host_resolved(&self, epoch: u64, host_id: String) {
        if *self.epoch.borrow() != epoch {
            return;
        }
        {
            let mut core = self.core.borrow_mut();
            if core.host_device_id.is_none() {
                core.host_device_id = Some(host_id.clone());
                if core.host_name.is_none() || core.host_name.as_deref() == Some("This device") {
                    core.host_name = crate::sessions::device_name(&host_id)
                        .or_else(|| Some("This device".into()));
                }
            }
        }
        self.publish();
    }

    fn on_event(&self, epoch: u64, event: VoiceEvent) {
        if *self.epoch.borrow() != epoch {
            return;
        }
        let (changed, play_end) = self
            .core
            .borrow_mut()
            .reduce_event(event, Instant::now(), now_unix_ms());
        if play_end {
            crate::settings::play_sound("voice/end");
        }
        if changed {
            self.publish();
        }
    }

    fn on_finished(&self, epoch: u64, result: Result<(), VoiceRejection>) {
        if *self.epoch.borrow() != epoch {
            return;
        }
        self.cancel_active_handle();
        let play_end = self.core.borrow_mut().finish(result, Instant::now());
        if play_end {
            crate::settings::play_sound("voice/end");
        }
        self.publish();
    }

    fn set_muted(&self, muted: bool) {
        let changed = self.core.borrow_mut().set_muted(muted, Instant::now());
        if changed {
            if let Some(call) = self.active.borrow().as_ref() {
                call.mute_tx.send_replace(muted);
            }
            self.publish();
        }
    }

    fn toggle_mute(&self) {
        let next = !self.core.borrow().view.muted();
        self.set_muted(next);
    }

    fn set_stage_open(&self, open: bool) {
        if self.core.borrow_mut().set_stage_open(open) {
            self.publish();
        }
    }

    fn dismiss_error(&self) {
        if self.core.borrow_mut().dismiss_error() {
            self.publish();
        }
    }

    fn check_codex_on(self: &Rc<Self>, rpc: &Rpc, force: bool) {
        let same = self
            .codex_rpc
            .borrow()
            .as_ref()
            .is_some_and(|old| old.same(rpc));
        if same
            && !force
            && (self.core.borrow().codex_ready.is_some() || *self.codex_checking.borrow())
        {
            return;
        }
        if !same {
            self.core.borrow_mut().codex_ready = None;
            self.publish();
        }
        *self.codex_rpc.borrow_mut() = Some(rpc.clone());
        *self.codex_checking.borrow_mut() = true;
        let gen_id = {
            let mut g = self.codex_check_gen.borrow_mut();
            *g = g.wrapping_add(1);
            *g
        };
        let weak = Rc::downgrade(self);
        let rpc = rpc.clone();
        self.tasks.spawn(async move {
            let answer = rpc.call(zeron_rpc::methods::LIST_HARNESSES, json!({})).await;
            let Some(this) = weak.upgrade() else {
                return;
            };
            if *this.codex_check_gen.borrow() != gen_id {
                return;
            }
            *this.codex_checking.borrow_mut() = false;
            if let Ok(Json::Array(list)) = answer {
                let ready = codex_ready_from_harnesses(&list);
                let changed = {
                    let mut core = this.core.borrow_mut();
                    if core.codex_ready != Some(ready) {
                        core.codex_ready = Some(ready);
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    this.publish();
                }
            }
        });
    }

    fn check_codex(self: &Rc<Self>, force: bool) {
        if let Some(rpc) = engine::get().current() {
            self.check_codex_on(&rpc, force);
        }
    }

    fn on_engine_connect(self: &Rc<Self>, rpc: &Rpc) {
        let should_cancel = {
            let mut active = self.active.borrow_mut();
            match active.as_mut() {
                Some(call) => match &call.rpc {
                    Some(call_rpc) => !rpc.same(call_rpc),
                    None => {
                        call.rpc = Some(rpc.clone());
                        false
                    }
                },
                None => false,
            }
        };
        if should_cancel {
            self.cancel();
        }
        self.check_codex_on(rpc, false);
    }

    fn orb_frame(&self, args: &Value) -> Value {
        let slot = match args.field("slot") {
            Some(Value::Str(s)) => &**s,
            _ => "stage",
        };
        let size = match args.field("size") {
            Some(Value::Str(s)) => &**s,
            _ => match slot {
                "stage" => "hero",
                "composer" => "inline",
                _ => "avatar",
            },
        };
        let animating = args.field("animating").is_some_and(Value::truthy);
        let reduced = args.field("reduced").is_some_and(Value::truthy);
        let frame = self
            .core
            .borrow_mut()
            .render_orb_frame(slot, size, animating, reduced, Instant::now());
        frame.to_value()
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_remote_call(
    port: u16,
    data_dir: PathBuf,
    token_file: Option<PathBuf>,
    host_device_id: Option<String>,
    host_tx: Option<oneshot::Sender<String>>,
    config: ChatConfig,
    voice: Option<String>,
    cancel: CancellationToken,
    events: mpsc::Sender<VoiceEvent>,
    muted: watch::Receiver<bool>,
    stop_tracker: Arc<StopTracker>,
) -> Result<(), VoiceRejection> {
    let setup = async {
        let client = Arc::new(
            zeron_rpc::connect_ipc_with_token_file(port, token_file.as_deref(), Some(&data_dir))
                .await
                .map_err(|_| VoiceRejection::Protocol)?,
        );
        let host = match host_device_id {
            Some(id) => id,
            None => {
                let answer = tokio::time::timeout(
                    Duration::from_secs(5),
                    client.call(zeron_rpc::methods::LOCAL_DEVICE, json!({})),
                )
                .await
                .map_err(|_| VoiceRejection::Protocol)?
                .map_err(|_| VoiceRejection::Protocol)?;
                let id = answer["deviceId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or(VoiceRejection::Protocol)?
                    .to_owned();
                if let Some(tx) = host_tx {
                    let _ = tx.send(id.clone());
                }
                id
            }
        };
        let codex = if std::env::var_os("ZERON_VOICE_MEDIA_DIR").is_some() {
            None
        } else {
            tokio::task::spawn_blocking(resolve_codex_executable)
                .await
                .ok()
                .flatten()
        };
        let desktop_media = zeron_voice_media::DesktopMedia::for_codex(codex.as_deref())?;
        let media: Arc<dyn VoiceMediaEndpoint> = Arc::new(PermittedDesktopMedia(desktop_media));
        let control: Arc<dyn VoiceControlTransport> = Arc::new(TrackedControlTransport {
            inner: Arc::new(zeron_voice_session::RpcTransport { client, host }),
            tracker: stop_tracker,
        });
        Ok::<_, VoiceRejection>((control, media))
    };

    let (control, media) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(()),
        res = setup => res?,
    };

    zeron_voice_session::run(control, media, config, voice, cancel, events, muted).await
}

pub(crate) fn install(cx: &mut WindowContext, host: &ScriptHost) {
    engine::install(cx);
    let controller = VoiceController::new(cx.tasks.clone(), host);

    let weak: Weak<VoiceController> = Rc::downgrade(&controller);
    host.action("voice.start", move |args| {
        if let Some(c) = weak.upgrade() {
            c.start(&value_json(&args));
        }
    });

    let weak = Rc::downgrade(&controller);
    host.action("voice.stop", move |_| {
        if let Some(c) = weak.upgrade() {
            c.cancel();
        }
    });

    let weak = Rc::downgrade(&controller);
    host.action("voice.set_muted", move |args| {
        if let Some(c) = weak.upgrade() {
            let muted = match &args {
                Value::Bool(b) => Some(*b),
                _ => value_json(&args)["muted"].as_bool(),
            };
            if let Some(muted) = muted {
                c.set_muted(muted);
            }
        }
    });

    let weak = Rc::downgrade(&controller);
    host.action("voice.toggle_mute", move |_| {
        if let Some(c) = weak.upgrade() {
            c.toggle_mute();
        }
    });

    let weak = Rc::downgrade(&controller);
    host.action("voice.set_stage_open", move |args| {
        if let Some(c) = weak.upgrade() {
            let open = match &args {
                Value::Bool(b) => Some(*b),
                _ => value_json(&args)["open"].as_bool(),
            };
            if let Some(open) = open {
                c.set_stage_open(open);
            }
        }
    });

    let weak = Rc::downgrade(&controller);
    host.action("voice.dismiss_error", move |_| {
        if let Some(c) = weak.upgrade() {
            c.dismiss_error();
        }
    });

    let weak = Rc::downgrade(&controller);
    host.action("voice.check_codex", move |args| {
        if let Some(c) = weak.upgrade() {
            let force = match &args {
                Value::Bool(b) => *b,
                _ => value_json(&args)["force"].as_bool().unwrap_or(false),
            };
            c.check_codex(force);
        }
    });

    let weak = Rc::downgrade(&controller);
    host.function("voice.orb_frame", move |args| match weak.upgrade() {
        Some(c) => c.orb_frame(&args),
        None => Value::Nil,
    });

    let weak = Rc::downgrade(&controller);
    engine::get().on_connect(move |rpc| {
        if let Some(c) = weak.upgrade() {
            c.on_engine_connect(rpc);
        }
    });

    let keep = RefCell::new(Some(controller));
    cx.on_closed(move || {
        if let Some(c) = keep.borrow_mut().take() {
            c.cancel();
        }
    });
}

// ---------------------------------------------------------------------------
// Local Codex executable discovery (macOS GUI login-shell + standard paths)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscoveryPlatform {
    Unix,
    Windows,
}

impl DiscoveryPlatform {
    fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Unix
        }
    }
}

const LAUNCHABLE_WINDOWS_EXTENSIONS: [&str; 4] = ["com", "exe", "bat", "cmd"];

const SYSTEM_PATH_DIRS: &[&str] = &[
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
    "/snap/bin",
    "/usr/games",
    "/usr/local/games",
    "/System/Cryptexes/App/usr/bin",
    "/Library/Apple/usr/bin",
];

fn resolve_codex_executable() -> Option<PathBuf> {
    resolve_codex_executable_with(
        &|key| std::env::var_os(key),
        login_shell_path(),
        DiscoveryPlatform::current(),
    )
}

fn resolve_codex_executable_with(
    env: &impl Fn(&str) -> Option<OsString>,
    login_path: Option<OsString>,
    platform: DiscoveryPlatform,
) -> Option<PathBuf> {
    if let Some(override_path) = env("CODEX_EXECUTABLE").filter(|p| !p.is_empty()) {
        let path = PathBuf::from(override_path);
        return is_runnable_candidate(&path, platform).then_some(path);
    }

    let mut extra = Vec::new();
    if let Some(home) = home_dir_with(env, platform) {
        extra.push(home.join(".local").join("bin").join("codex"));
        extra.push(home.join(".codex").join("bin").join("codex"));
        extra.push(home.join(".npm-global").join("bin").join("codex"));
    }
    if platform == DiscoveryPlatform::Unix {
        extra.push(PathBuf::from("/opt/homebrew/bin/codex"));
        extra.push(PathBuf::from("/usr/local/bin/codex"));
    }

    let candidates = gather_candidates("codex", extra, env, login_path, platform);
    select_best_codex_candidate(candidates)
}

fn home_dir_with(
    env: &impl Fn(&str) -> Option<OsString>,
    platform: DiscoveryPlatform,
) -> Option<PathBuf> {
    if platform == DiscoveryPlatform::Windows {
        return env_path(env, "USERPROFILE").or_else(|| {
            env_path(env, "HOME").filter(|home| is_windows_absolute(home) && home.is_dir())
        });
    }
    env_path(env, "HOME")
}

fn env_path(env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Option<PathBuf> {
    env(key).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn is_windows_absolute(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    drive || text.starts_with(r"\\")
}

fn is_bare_system_path(path: Option<&OsStr>) -> bool {
    path.is_none_or(|path| {
        std::env::split_paths(path).all(|dir| {
            dir.as_os_str().is_empty()
                || SYSTEM_PATH_DIRS.iter().any(|s| dir == Path::new(s))
                || dir.starts_with("/var/run/com.apple.security.cryptexd")
        })
    })
}

fn candidate_names(
    exe: &str,
    env: &impl Fn(&str) -> Option<OsString>,
    platform: DiscoveryPlatform,
) -> Vec<OsString> {
    if platform != DiscoveryPlatform::Windows || Path::new(exe).extension().is_some() {
        return vec![OsString::from(exe)];
    }
    let configured = env("PATHEXT")
        .filter(|v| !v.is_empty())
        .map(|v| {
            v.to_string_lossy()
                .split(';')
                .filter(|ext| !ext.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let launchable = |ext: &str| {
        LAUNCHABLE_WINDOWS_EXTENSIONS
            .iter()
            .any(|c| ext.trim_start_matches('.').eq_ignore_ascii_case(c))
    };
    let ordered = if configured.is_empty() {
        LAUNCHABLE_WINDOWS_EXTENSIONS
            .iter()
            .map(|ext| format!(".{ext}"))
            .collect::<Vec<_>>()
    } else {
        configured.into_iter().filter(|e| launchable(e)).collect()
    };
    ordered
        .into_iter()
        .map(|ext| {
            let mut name = OsString::from(exe);
            if !ext.starts_with('.') {
                name.push(".");
            }
            name.push(&ext);
            name
        })
        .collect()
}

fn extra_variants(
    path: PathBuf,
    names: &[OsString],
    platform: DiscoveryPlatform,
) -> Vec<PathBuf> {
    if platform != DiscoveryPlatform::Windows || path.extension().is_some() {
        return vec![path];
    }
    names.iter().map(|name| path.with_file_name(name)).collect()
}

fn node_manager_bins_with(
    env: &impl Fn(&str) -> Option<OsString>,
    platform: DiscoveryPlatform,
) -> Vec<PathBuf> {
    let home = home_dir_with(env, platform);
    let mut dirs = Vec::new();

    if platform == DiscoveryPlatform::Windows
        && let Some(active) = env_path(env, "FNM_MULTISHELL_PATH")
    {
        dirs.push(active);
    }

    let mut fnm_roots: Vec<PathBuf> = env("FNM_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .collect();
    if platform == DiscoveryPlatform::Windows
        && let Some(roaming) = env_path(env, "APPDATA")
            .or_else(|| env_path(env, "USERPROFILE").map(|p| p.join("AppData").join("Roaming")))
    {
        fnm_roots.push(roaming.join("fnm"));
    }
    if let Some(home) = &home {
        fnm_roots.push(home.join(".local").join("share").join("fnm"));
        fnm_roots.push(home.join("Library").join("Application Support").join("fnm"));
        fnm_roots.push(home.join(".fnm"));
    }
    for root in fnm_roots {
        let default = root.join("aliases").join("default");
        dirs.push(if platform == DiscoveryPlatform::Windows {
            default
        } else {
            default.join("bin")
        });
    }

    if platform == DiscoveryPlatform::Windows {
        if let Some(dir) = env_path(env, "NVM_SYMLINK") {
            dirs.push(dir);
        }
        if let Some(root) = env_path(env, "VOLTA_HOME").or_else(|| {
            env_path(env, "LOCALAPPDATA")
                .or_else(|| env_path(env, "USERPROFILE").map(|p| p.join("AppData").join("Local")))
                .map(|local| local.join("Volta"))
        }) {
            dirs.push(root.join("bin"));
        }
        if let Some(dir) = env_path(env, "PNPM_HOME") {
            dirs.push(dir);
        }
        let local = env_path(env, "LOCALAPPDATA")
            .or_else(|| env_path(env, "USERPROFILE").map(|p| p.join("AppData").join("Local")));
        if let Some(npm) = env_path(env, "APPDATA")
            .or_else(|| env_path(env, "USERPROFILE").map(|p| p.join("AppData").join("Roaming")))
        {
            dirs.push(npm.join("npm"));
        }
        if let Some(local) = &local {
            dirs.push(local.join("pnpm"));
            dirs.push(local.join("Programs").join("nodejs"));
        }
        if let Some(home) = &home {
            dirs.push(home.join("scoop").join("shims"));
            dirs.push(home.join(".local").join("bin"));
            dirs.push(home.join(".bun").join("bin"));
        }
    } else {
        if let Some(volta) = env_path(env, "VOLTA_HOME") {
            dirs.push(volta.join("bin"));
        }
        if let Some(pnpm) = env_path(env, "PNPM_HOME") {
            dirs.push(pnpm);
        }
        if let Some(home) = &home {
            dirs.push(home.join(".volta").join("bin"));
            dirs.push(home.join(".bun").join("bin"));
            dirs.push(home.join("Library").join("pnpm"));
            dirs.push(home.join(".local").join("share").join("pnpm"));
            let nvm = home.join(".nvm").join("versions").join("node");
            if let Ok(entries) = std::fs::read_dir(&nvm) {
                let mut versions: Vec<PathBuf> = entries
                    .flatten()
                    .map(|entry| entry.path().join("bin"))
                    .collect();
                versions.sort();
                versions.reverse();
                dirs.append(&mut versions);
            }
        }
    }
    dirs
}

fn is_lazy_installer(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 256];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let read = file.read(&mut head).unwrap_or(0);
    let head = &head[..read];
    if !head.starts_with(b"#!") {
        return false;
    }
    let text = String::from_utf8_lossy(head);
    text.contains("# ascii-harness-shim") || text.contains("# ascii-lazy-harness")
}

fn is_runnable_candidate(path: &Path, platform: DiscoveryPlatform) -> bool {
    if !path.is_file() {
        return false;
    }
    if platform == DiscoveryPlatform::Windows {
        return path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| {
                LAUNCHABLE_WINDOWS_EXTENSIONS
                    .iter()
                    .any(|c| ext.eq_ignore_ascii_case(c))
            });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            && !is_lazy_installer(path)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn gather_candidates(
    exe: &str,
    extra: Vec<PathBuf>,
    env: &impl Fn(&str) -> Option<OsString>,
    login_path: Option<OsString>,
    platform: DiscoveryPlatform,
) -> Vec<PathBuf> {
    let names = candidate_names(exe, env, platform);
    let variants =
        |dir: PathBuf| -> Vec<PathBuf> { names.iter().map(|name| dir.join(name)).collect() };
    let from_path = |path: OsString| {
        std::env::split_paths(&path)
            .filter(|dir| !dir.as_os_str().is_empty())
            .flat_map(variants)
            .collect::<Vec<_>>()
    };
    let own_path = env("PATH");
    let login_first =
        platform == DiscoveryPlatform::Unix && is_bare_system_path(own_path.as_deref());
    let own = own_path.map(from_path).unwrap_or_default();
    let shell = login_path.map(from_path).unwrap_or_default();
    let mut raw = if login_first {
        [shell, own].concat()
    } else {
        [own, shell].concat()
    };
    raw.extend(
        extra
            .into_iter()
            .flat_map(|path| extra_variants(path, &names, platform)),
    );
    raw.extend(
        node_manager_bins_with(env, platform)
            .into_iter()
            .flat_map(variants),
    );

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for path in raw {
        if !is_runnable_candidate(&path, platform) {
            continue;
        }
        let key = path.canonicalize().unwrap_or_else(|_| path.clone());
        if seen.insert(key) {
            out.push(path);
        }
    }
    out
}

fn codex_package_version(codex_executable: &Path) -> Option<semver::Version> {
    let canonical = codex_executable.canonicalize().ok()?;
    let root = canonical.parent()?.parent()?;
    let bytes = std::fs::read(root.join("codex-package.json")).ok()?;
    let manifest: Json = serde_json::from_slice(&bytes).ok()?;
    manifest["version"]
        .as_str()
        .and_then(|v| semver::Version::parse(v).ok())
}

fn parse_version_output(bytes: &[u8]) -> Option<semver::Version> {
    String::from_utf8_lossy(bytes)
        .split_whitespace()
        .find_map(|word| {
            let word = word.trim_matches(|c: char| matches!(c, '(' | ')' | ','));
            semver::Version::parse(word.trim_start_matches('v')).ok()
        })
}

fn probe_binary_version(path: &Path) -> Option<semver::Version> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut command = Command::new(path);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take()?;
    let read_pipe = |pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.take(65_536).read_to_end(&mut bytes);
            bytes
        })
    };
    let r1 = read_pipe(Box::new(stdout));
    let r2 = read_pipe(Box::new(stderr));
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    }?;
    if !status.success() {
        return None;
    }
    let mut bytes = Vec::new();
    for reader in [r1, r2] {
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if !reader.is_finished() {
            return None;
        }
        bytes.extend(reader.join().unwrap_or_default());
        bytes.push(b' ');
    }
    parse_version_output(&bytes)
}

fn candidate_version(path: &Path) -> Option<semver::Version> {
    codex_package_version(path).or_else(|| probe_binary_version(path))
}

fn select_best_codex_candidate(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    if candidates.is_empty() {
        return None;
    }
    let with_helper: Vec<PathBuf> = candidates
        .iter()
        .filter(|p| zeron_voice_media::installed_helper(p).is_ok())
        .cloned()
        .collect();
    let pool = if !with_helper.is_empty() {
        with_helper
    } else {
        candidates
    };
    let mut best = pool[0].clone();
    if pool.len() > 1 {
        let mut best_version = candidate_version(&best);
        for path in pool.iter().skip(1) {
            let next = candidate_version(path);
            if next.as_ref().is_some_and(|next| {
                best_version
                    .as_ref()
                    .is_none_or(|cur| next.cmp_precedence(cur).is_gt())
            }) {
                best = path.clone();
                best_version = next;
            }
        }
    }
    Some(best)
}

#[cfg(unix)]
fn login_shell_path() -> Option<OsString> {
    if std::env::var_os("ZERON_NO_LOGIN_SHELL").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    static CACHED: OnceLock<Option<OsString>> = OnceLock::new();
    CACHED.get_or_init(unix_shell::capture_path).clone()
}

#[cfg(not(unix))]
fn login_shell_path() -> Option<OsString> {
    None
}

#[cfg(unix)]
mod unix_shell {
    use std::ffi::OsString;
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const BEGIN: &str = "__ZERON_VOICE_ENV_BEGIN__";
    const END: &str = "__ZERON_VOICE_ENV_END__";
    const MAX_OUTPUT: usize = 512 * 1024;
    const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);
    const TOTAL_BUDGET: Duration = Duration::from_secs(10);

    pub(super) fn capture_path() -> Option<OsString> {
        let deadline = Instant::now() + TOTAL_BUDGET;
        for shell in user_shells() {
            if Instant::now() >= deadline {
                break;
            }
            if let Some(path) = snapshot_shell(&shell, ATTEMPT_TIMEOUT, deadline) {
                return Some(path);
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(path) = launchctl_path() {
            return Some(path);
        }
        None
    }

    fn user_shells() -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(s) = std::env::var_os("SHELL").filter(|s| !s.is_empty()) {
            candidates.push(PathBuf::from(s));
        }
        if let Some(p) = passwd_shell() {
            candidates.push(p);
        }
        candidates.push(PathBuf::from("/bin/zsh"));
        candidates.push(PathBuf::from("/bin/bash"));
        candidates.push(PathBuf::from("/bin/sh"));
        let mut seen = std::collections::HashSet::new();
        candidates
            .into_iter()
            .filter(|p| {
                let name = p.file_name().map(|n| n.to_string_lossy().to_string());
                let blocked = matches!(name.as_deref(), Some("nologin" | "false") | None);
                !blocked && is_executable(p) && seen.insert(p.clone())
            })
            .collect()
    }

    fn passwd_shell() -> Option<PathBuf> {
        unsafe {
            let pw = libc::getpwuid(libc::getuid());
            if pw.is_null() || (*pw).pw_shell.is_null() {
                return None;
            }
            let shell = std::ffi::CStr::from_ptr((*pw).pw_shell);
            (!shell.to_bytes().is_empty())
                .then(|| PathBuf::from(std::ffi::OsStr::from_bytes(shell.to_bytes())))
        }
    }

    fn is_executable(p: &Path) -> bool {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }

    fn shell_name(shell: &Path) -> String {
        shell
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    fn attempt_flag_sets(shell: &Path) -> Vec<Vec<&'static str>> {
        match shell_name(shell).as_str() {
            "csh" | "tcsh" => vec![vec!["-c"]],
            "fish" => vec![vec!["-l", "-c"], vec!["-c"]],
            _ => vec![vec!["-l", "-i", "-c"], vec!["-l", "-c"]],
        }
    }

    fn script(shell: &Path) -> String {
        if shell_name(shell) == "nu" {
            format!("print '{BEGIN}'; ^env; print '{END}'")
        } else {
            format!("echo {BEGIN}; env; echo {END}")
        }
    }

    fn snapshot_shell(shell: &Path, timeout: Duration, deadline: Instant) -> Option<OsString> {
        let script = script(shell);
        for flags in attempt_flag_sets(shell) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let output = run_and_capture(shell, &flags, &script, timeout.min(remaining));
            if let Some(path) = parse_path(&output) {
                return Some(path);
            }
        }
        None
    }

    fn set_nonblocking(fd: std::os::fd::RawFd) -> bool {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return false;
        }
        unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0 }
    }

    fn run_and_capture(shell: &Path, flags: &[&str], script: &str, timeout: Duration) -> Vec<u8> {
        let mut cmd = std::process::Command::new(shell);
        cmd.args(flags)
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("ZERON_RESOLVING_ENVIRONMENT", "1")
            .env("TERM", "dumb");
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let Ok(mut child) = cmd.spawn() else {
            return Vec::new();
        };
        let kill = |child: &mut std::process::Child| {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.kill();
            let _ = child.wait();
        };
        let Some(pipe) = child.stdout.take() else {
            kill(&mut child);
            return Vec::new();
        };
        if !set_nonblocking(pipe.as_raw_fd()) {
            drop(pipe);
            kill(&mut child);
            return Vec::new();
        }
        let mut stdout = Some(pipe);
        let mut buf = Vec::new();
        let deadline = Instant::now() + timeout;
        let mut exited_at: Option<Instant> = None;
        let mut eof = false;
        let mut chunk = [0u8; 8192];
        loop {
            if !eof && let Some(ref mut pipe) = stdout {
                let mut pfd = libc::pollfd {
                    fd: pipe.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let ready = unsafe { libc::poll(&mut pfd, 1, 20) };
                if ready > 0 {
                    loop {
                        if buf.len() >= MAX_OUTPUT {
                            eof = true;
                            break;
                        }
                        match pipe.read(&mut chunk) {
                            Ok(0) => {
                                eof = true;
                                break;
                            }
                            Ok(n) => {
                                let keep = n.min(MAX_OUTPUT - buf.len());
                                buf.extend_from_slice(&chunk[..keep]);
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(_) => {
                                eof = true;
                                break;
                            }
                        }
                    }
                } else if ready < 0
                    && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                {
                    eof = true;
                }
                if eof {
                    stdout = None;
                }
            }
            if find_subslice(&buf, END.as_bytes()).is_some() {
                break;
            }
            match exited_at {
                Some(_) if eof => break,
                Some(at) if at.elapsed() >= Duration::from_millis(250) => break,
                Some(_) => {}
                None => match child.try_wait() {
                    Ok(Some(_)) => {
                        exited_at = Some(Instant::now());
                        if eof {
                            break;
                        }
                    }
                    Ok(None) if Instant::now() >= deadline => break,
                    Ok(None) => {}
                    Err(_) => break,
                },
            }
        }
        drop(stdout);
        if exited_at.is_none() {
            kill(&mut child);
        }
        buf
    }

    #[cfg(target_os = "macos")]
    fn launchctl_path() -> Option<OsString> {
        let mut child = std::process::Command::new("/bin/launchctl")
            .args(["getenv", "PATH"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while child.try_wait().ok()?.is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut out = Vec::new();
        child.stdout.take()?.read_to_end(&mut out).ok()?;
        let trimmed = out.trim_ascii();
        (!trimmed.is_empty()).then(|| OsString::from_vec(trimmed.to_vec()))
    }

    pub(super) fn parse_path(output: &[u8]) -> Option<OsString> {
        let begin = rfind_subslice(output, BEGIN.as_bytes())?;
        let after = &output[begin + BEGIN.len()..];
        let end = find_subslice(after, END.as_bytes())?;
        for line in after[..end].split(|b| *b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(value) = line.strip_prefix(b"PATH=")
                && !value.is_empty()
            {
                return Some(OsString::from_vec(value.to_vec()));
            }
        }
        None
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).rposition(|w| w == needle)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    struct LiveTestGuard;
    impl LiveTestGuard {
        fn set(live: bool) -> Self {
            TEST_VOICE_LIVE.with(|c| c.set(Some(live)));
            Self
        }
    }
    impl Drop for LiveTestGuard {
        fn drop(&mut self) {
            TEST_VOICE_LIVE.with(|c| c.set(None));
        }
    }

    fn make_snapshot(phase: VoicePhase, generation: u64) -> VoiceSnapshot {
        VoiceSnapshot {
            session_id: "sess-1".into(),
            chat_id: "voice-orchestrator-42".into(),
            generation,
            phase,
            muted: false,
            playing: false,
            work: VoiceWork::Idle,
            reason: None,
            voice: Some("ember".into()),
            voices: vec!["ember".into(), "juniper".into()],
        }
    }

    #[test]
    fn voice_core_initial_and_phase_json_match_contract() {
        let mut core = VoiceCore::default();
        let initial = core.voice_json();
        assert_eq!(initial["phase"], "closed");
        assert_eq!(initial["stageOpen"], false);
        assert_eq!(initial["orb"], "breathing");
        assert_eq!(initial["chatId"], Json::Null);
        assert_eq!(initial["hostDeviceId"], Json::Null);
        assert_eq!(initial["hostName"], Json::Null);
        assert_eq!(initial["work"], "idle");
        assert_eq!(initial["muted"], false);
        assert_eq!(initial["speaking"], false);
        assert_eq!(initial["caption"], "");
        assert_eq!(initial["captionRole"], Json::Null);
        assert_eq!(initial["captionItem"], Json::Null);
        assert_eq!(initial["voices"], json!(DEFAULT_VOICES));
        assert_eq!(initial["activeSinceMs"], Json::Null);
        assert_eq!(initial["reason"], Json::Null);
        assert_eq!(initial["codexReady"], Json::Null);

        let t0 = Instant::now();
        core.begin_call(Some("dev-1".into()), Some("MacBook".into()), true, t0);
        let checking = core.voice_json();
        assert_eq!(checking["phase"], "checking");
        assert_eq!(checking["stageOpen"], true);
        assert_eq!(checking["orb"], "connecting");
        assert_eq!(checking["hostDeviceId"], "dev-1");
        assert_eq!(checking["hostName"], "MacBook");
        assert!(core.is_live());

        let (changed, end_chime) = core.reduce_event(
            VoiceEvent::Snapshot {
                snapshot: make_snapshot(VoicePhase::Starting, 1),
            },
            t0,
            1_700_000_000_000,
        );
        assert!(changed);
        assert!(!end_chime);
        assert_eq!(core.voice_json()["phase"], "starting");
        assert_eq!(core.voice_json()["orb"], "connecting");
        assert_eq!(core.voice_json()["chatId"], "voice-orchestrator-42");
        assert_eq!(core.voice_json()["voices"], json!(["ember", "juniper"]));
        assert_eq!(core.voice_json()["activeSinceMs"], Json::Null);

        core.reduce_event(
            VoiceEvent::Snapshot {
                snapshot: make_snapshot(VoicePhase::Active, 1),
            },
            t0,
            1_700_000_001_234,
        );
        let active = core.voice_json();
        assert_eq!(active["phase"], "active");
        assert_eq!(active["orb"], "listening");
        assert_eq!(active["activeSinceMs"], 1_700_000_001_234u64);

        // Work state transitions
        let mut working = make_snapshot(VoicePhase::Active, 1);
        working.work = VoiceWork::Working;
        core.reduce_event(VoiceEvent::Snapshot { snapshot: working }, t0, 1_700_000_002_000);
        assert_eq!(core.voice_json()["work"], "working");
        assert_eq!(core.voice_json()["orb"], "working");
        assert_eq!(core.voice_json()["activeSinceMs"], 1_700_000_001_234u64);

        let mut awaiting = make_snapshot(VoicePhase::Active, 1);
        awaiting.work = VoiceWork::AwaitingInput;
        core.reduce_event(VoiceEvent::Snapshot { snapshot: awaiting }, t0, 1_700_000_003_000);
        assert_eq!(core.voice_json()["work"], "awaitingInput");
        assert_eq!(core.voice_json()["orb"], "solving");

        // Speaker levels drive speaking + composing orb + quantized levels
        core.reduce_event(
            VoiceEvent::Levels {
                generation: 1,
                microphone: 32_768,
                speaker: 16_384,
            },
            t0,
            1_700_000_003_100,
        );
        assert_eq!(core.voice_json()["speaking"], true);
        assert_eq!(core.voice_json()["orb"], "composing");
        let levels = core.levels_json();
        assert!((levels["mic"].as_f64().unwrap() - 0.5).abs() <= 0.002);
        assert!((levels["speaker"].as_f64().unwrap() - 0.25).abs() <= 0.002);

        // Muting zeroes mic level while keeping speaker level
        assert!(core.set_muted(true, t0));
        assert_eq!(core.voice_json()["muted"], true);
        assert_eq!(core.levels_json()["mic"], 0.0);
        assert!(core.levels_json()["speaker"].as_f64().unwrap() > 0.2);

        // Stopping phase
        let stopping = make_snapshot(VoicePhase::Stopping, 1);
        core.reduce_event(VoiceEvent::Snapshot { snapshot: stopping }, t0, 1_700_000_004_000);
        assert_eq!(core.voice_json()["phase"], "stopping");
        assert_eq!(core.voice_json()["orb"], "connecting");

        // Caption partial + final
        core.reduce_event(
            VoiceEvent::Partial {
                generation: 1,
                item_id: Some("item-7".into()),
                text: "Hello ".into(),
            },
            t0,
            1_700_000_004_100,
        );
        assert_eq!(core.voice_json()["caption"], "Hello ");
        assert_eq!(core.voice_json()["captionRole"], Json::Null);
        assert_eq!(core.voice_json()["captionItem"], "item-7");

        core.reduce_event(
            VoiceEvent::Final {
                transcript: VoiceTranscript {
                    session_id: "sess-1".into(),
                    item_id: "item-7".into(),
                    role: VoiceRole::Assistant,
                    text: "Hello there!".into(),
                    promoted_message_id: None,
                },
            },
            t0,
            1_700_000_004_200,
        );
        assert_eq!(core.voice_json()["caption"], "Hello there!");
        assert_eq!(core.voice_json()["captionRole"], "assistant");
        assert_eq!(core.voice_json()["captionItem"], "item-7");

        core.reduce_event(
            VoiceEvent::Final {
                transcript: VoiceTranscript {
                    session_id: "sess-1".into(),
                    item_id: "item-8".into(),
                    role: VoiceRole::User,
                    text: "Thanks".into(),
                    promoted_message_id: None,
                },
            },
            t0,
            1_700_000_004_300,
        );
        assert_eq!(core.voice_json()["caption"], "Thanks");
        assert_eq!(core.voice_json()["captionRole"], "user");
        assert_eq!(core.voice_json()["captionItem"], "item-8");
    }

    #[test]
    fn all_eighteen_voice_rejections_serialize_exact_camel_case() {
        let cases = [
            (VoiceRejection::ChatgptRequired, "chatgptRequired"),
            (
                VoiceRejection::NativeRuntimeUnavailable,
                "nativeRuntimeUnavailable",
            ),
            (
                VoiceRejection::MicrophonePermissionDenied,
                "microphonePermissionDenied",
            ),
            (
                VoiceRejection::MicrophoneMetadataMissing,
                "microphoneMetadataMissing",
            ),
            (VoiceRejection::DeviceUnavailable, "deviceUnavailable"),
            (VoiceRejection::RemoteHost, "remoteHost"),
            (VoiceRejection::Busy, "busy"),
            (VoiceRejection::WrongHarness, "wrongHarness"),
            (
                VoiceRejection::IncludedUsageUnavailable,
                "includedUsageUnavailable",
            ),
            (
                VoiceRejection::CreditExclusionUnverified,
                "creditExclusionUnverified",
            ),
            (VoiceRejection::AudioFormatUnverified, "audioFormatUnverified"),
            (VoiceRejection::DuplexUnverified, "duplexUnverified"),
            (VoiceRejection::Disabled, "disabled"),
            (VoiceRejection::Unsupported, "unsupported"),
            (VoiceRejection::InvalidLease, "invalidLease"),
            (VoiceRejection::StaleGeneration, "staleGeneration"),
            (VoiceRejection::Overflow, "overflow"),
            (VoiceRejection::Protocol, "protocol"),
        ];
        assert_eq!(cases.len(), 18);
        let now = Instant::now();
        for (variant, expected) in cases {
            let mut core = VoiceCore::default();
            core.begin_call(None, None, true, now);
            let play_end = core.finish(Err(variant), now);
            assert!(!play_end, "pre-active failure should not play end chime");
            let snap = core.voice_json();
            assert_eq!(snap["phase"], "failed");
            assert_eq!(snap["reason"], expected);
            assert_eq!(snap["stageOpen"], false);
            assert_eq!(core.levels_json(), json!({ "mic": 0.0, "speaker": 0.0 }));
            assert!(core.dismiss_error());
            assert_eq!(core.voice_json()["phase"], "closed");
            assert_eq!(core.voice_json()["reason"], Json::Null);
        }
    }

    #[test]
    fn chime_rules_and_codex_ready_and_config_parsing() {
        let now = Instant::now();
        let mut core = VoiceCore::default();
        assert!(!core.end_sounds());
        core.begin_call(None, None, true, now);
        // Hanging up while connecting plays end chime (reason is None)
        assert!(core.reset_session(VoicePhase::Closed, None, true, now));
        // Double reset does not replay end chime
        assert!(!core.reset_session(VoicePhase::Closed, None, true, now));

        // Active call that subsequently fails plays end chime
        core.begin_call(None, None, true, now);
        core.reduce_event(
            VoiceEvent::Snapshot {
                snapshot: make_snapshot(VoicePhase::Active, 1),
            },
            now,
            1_000,
        );
        assert!(core.finish(Err(VoiceRejection::Protocol), now));

        // Codex readiness from ListHarnesses
        assert!(codex_ready_from_harnesses(&[json!({
            "id": "codex",
            "installed": true,
            "enabled": true
        })]));
        assert!(codex_ready_from_harnesses(&[json!({
            "id": "codex",
            "installed": true
        })]));
        assert!(!codex_ready_from_harnesses(&[json!({
            "id": "codex",
            "installed": true,
            "enabled": false
        })]));
        assert!(!codex_ready_from_harnesses(&[json!({
            "id": "codex",
            "installed": false
        })]));
        assert!(!codex_ready_from_harnesses(&[json!({
            "id": "claude-code",
            "installed": true,
            "enabled": true
        })]));

        // ChatConfig normalization
        let default_cfg = parse_chat_config(None);
        assert_eq!(default_cfg.harness, HarnessId::Codex);
        assert_eq!(default_cfg.sandbox, SandboxLevel::WorkspaceWrite);
        assert_eq!(default_cfg.model, None);

        let codex_cfg = parse_chat_config(Some(&json!({
            "harness": "codex",
            "model": "gpt-5.4",
            "reasoning": "high",
            "sandbox": "danger-full-access",
            "access": "supervised",
            "plan": true,
            "modelOptions": { "fast": true }
        })));
        assert_eq!(codex_cfg.harness, HarnessId::Codex);
        assert_eq!(codex_cfg.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(codex_cfg.reasoning, Some(zeron_proto::ReasoningLevel::High));
        assert_eq!(codex_cfg.sandbox, SandboxLevel::DangerFullAccess);
        assert_eq!(codex_cfg.access, AccessMode::Supervised);
        assert!(codex_cfg.plan);
        assert_eq!(codex_cfg.model_options.get("fast"), Some(&json!(true)));

        // Non-codex composer config falls back to default Codex config
        let foreign = parse_chat_config(Some(&json!({
            "harness": "claude-code",
            "model": "claude-opus-4-6"
        })));
        assert_eq!(foreign.harness, HarnessId::Codex);
        assert_eq!(foreign.model, None);
    }

    #[test]
    fn orb_frame_shape_strides_and_reduced_motion() {
        let mut core = VoiceCore::default();
        let t0 = Instant::now();
        core.begin_call(None, None, true, t0);
        core.reduce_event(
            VoiceEvent::Snapshot {
                snapshot: make_snapshot(VoicePhase::Active, 1),
            },
            t0,
            1_000,
        );
        core.reduce_event(
            VoiceEvent::Levels {
                generation: 1,
                microphone: 20_000,
                speaker: 10_000,
            },
            t0,
            1_010,
        );

        for (slot, size, expected_px) in [
            ("stage", "hero", 128.0),
            ("footer", "avatar", 64.0),
            ("composer", "inline", 20.0),
            ("stage", "large", 96.0),
        ] {
            let frame = core.render_orb_frame(slot, size, true, false, t0);
            assert_eq!(frame.size, expected_px);
            assert!(frame.r_min > 0.0 && frame.r_min.is_finite());
            assert_eq!(frame.lines.len() % 7, 0);
            assert_eq!(frame.dots.len() % 5, 0);
            assert!(!frame.dots.is_empty());
            assert!(frame.lines.iter().chain(&frame.dots).all(|v| v.is_finite()));
            for line in frame.lines.chunks_exact(7) {
                assert!((0.0..=1.0).contains(&line[5]), "line white: {}", line[5]);
                assert!(
                    (ORB_MIN_ALPHA..=1.0).contains(&line[6]),
                    "line alpha: {}",
                    line[6]
                );
            }
            for dot in frame.dots.chunks_exact(5) {
                assert!(dot[2] >= frame.r_min, "dot r {} < rMin {}", dot[2], frame.r_min);
                assert!((0.0..=1.0).contains(&dot[3]), "dot white: {}", dot[3]);
                assert!(
                    (ORB_MIN_ALPHA..=1.0).contains(&dot[4]),
                    "dot alpha: {}",
                    dot[4]
                );
            }
            let val = frame.to_value();
            assert_eq!(val.field("size").and_then(Value::as_f64), Some(f64::from(expected_px)));
            assert!(val.field("rMin").and_then(Value::as_f64).is_some());
            assert!(val.field("lines").is_some());
            assert!(val.field("dots").is_some());
        }

        // Reduced motion stays identical across time
        let still_a = core.render_orb_frame("footer", "avatar", true, true, t0);
        let still_b = core.render_orb_frame(
            "footer",
            "avatar",
            true,
            true,
            t0 + Duration::from_millis(500),
        );
        assert_eq!(still_a.dots, still_b.dots);
        assert_eq!(still_a.lines, still_b.lines);

        // Animating advances frame over time
        let anim_a = core.render_orb_frame("stage", "hero", true, false, t0);
        let anim_b = core.render_orb_frame(
            "stage",
            "hero",
            true,
            false,
            t0 + Duration::from_millis(250),
        );
        assert_ne!(anim_a.dots, anim_b.dots);
    }

    struct MockMedia {
        prepare_error: Option<VoiceRejection>,
        muted_history: Mutex<Vec<bool>>,
        closed: AtomicBool,
    }

    impl MockMedia {
        fn ok() -> Arc<Self> {
            Arc::new(Self {
                prepare_error: None,
                muted_history: Default::default(),
                closed: AtomicBool::new(false),
            })
        }

        fn failing(reason: VoiceRejection) -> Arc<Self> {
            Arc::new(Self {
                prepare_error: Some(reason),
                muted_history: Default::default(),
                closed: AtomicBool::new(false),
            })
        }
    }

    #[async_trait]
    impl VoiceMediaEndpoint for MockMedia {
        async fn prepare(&self) -> Result<(), VoiceRejection> {
            if let Some(reason) = self.prepare_error {
                return Err(reason);
            }
            Ok(())
        }
        async fn offer(&self) -> Result<remote::Sdp, VoiceRejection> {
            remote::Sdp::new("v=0\r\noffer".into())
        }
        async fn apply_answer(&self, _: remote::Sdp) -> Result<(), VoiceRejection> {
            Ok(())
        }
        async fn set_muted(&self, muted: bool) -> Result<(), VoiceRejection> {
            self.muted_history.lock().unwrap().push(muted);
            Ok(())
        }
        async fn levels(&self) -> Result<(u16, u16), VoiceRejection> {
            Ok((6_553, 13_107))
        }
        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    struct MockControl {
        prepare_error: Option<VoiceRejection>,
        calls: Mutex<Vec<String>>,
        owner_tx: Mutex<Option<mpsc::Sender<Result<VoiceEvent, VoiceRejection>>>>,
        owner_rx: Mutex<Option<mpsc::Receiver<Result<VoiceEvent, VoiceRejection>>>>,
        lease: remote::Lease,
    }

    impl MockControl {
        fn new(prepare_error: Option<VoiceRejection>) -> Arc<Self> {
            let (tx, rx) = mpsc::channel(16);
            Arc::new(Self {
                prepare_error,
                calls: Default::default(),
                owner_tx: Mutex::new(Some(tx)),
                owner_rx: Mutex::new(Some(rx)),
                lease: remote::Lease {
                    host_device_id: "dev-local".into(),
                    voice: VoiceLease {
                        session_id: "sess-mock".into(),
                        generation: 1,
                        token: "secret-token".into(),
                    },
                },
            })
        }

        fn push(&self, event: VoiceEvent) {
            if let Some(tx) = self.owner_tx.lock().unwrap().as_ref() {
                tx.try_send(Ok(event)).unwrap();
            }
        }
    }

    #[async_trait]
    impl VoiceControlTransport for MockControl {
        async fn call(
            &self,
            method: &str,
            payload: Json,
            _: u64,
        ) -> Result<Json, VoiceRejection> {
            self.calls.lock().unwrap().push(method.into());
            match method {
                zeron_rpc::methods::VOICE_CAPABILITIES_V2 => Ok(json!(remote::Capabilities {
                    protocol: remote::CAPABILITY.into(),
                    client_webrtc: true,
                    voices: vec!["ember".into()],
                })),
                zeron_rpc::methods::PREPARE_VOICE_V2 => {
                    if let Some(reason) = self.prepare_error {
                        return Err(reason);
                    }
                    Ok(json!(remote::Prepared {
                        lease: self.lease.clone(),
                        chat_id: "voice-orchestrator-mock".into(),
                        voices: vec!["ember".into(), "cove".into()],
                        heartbeat_seconds: 5,
                        lease_seconds: 15,
                    }))
                }
                zeron_rpc::methods::NEGOTIATE_VOICE_V2 => Ok(json!(remote::Negotiated {
                    negotiation_id: serde_json::from_value(payload["negotiationId"].clone())
                        .unwrap(),
                    answer: remote::Sdp::new("v=0\r\nanswer".into()).unwrap(),
                })),
                zeron_rpc::methods::REPORT_VOICE_MEDIA_V2 => {
                    Ok(json!({ "sequence": payload["sequence"] }))
                }
                zeron_rpc::methods::CONFIRM_VOICE_MEDIA_V2 => Ok(json!(VoiceSnapshot {
                    session_id: self.lease.voice.session_id.clone(),
                    chat_id: "voice-orchestrator-mock".into(),
                    generation: 1,
                    phase: VoicePhase::Active,
                    muted: false,
                    playing: false,
                    work: VoiceWork::Idle,
                    reason: None,
                    voice: Some("ember".into()),
                    voices: vec!["ember".into(), "cove".into()],
                })),
                _ => Ok(json!({ "ok": true })),
            }
        }

        async fn own(
            &self,
            _: &remote::Lease,
        ) -> Result<BoxStream<'static, Result<VoiceEvent, VoiceRejection>>, VoiceRejection> {
            let rx = self
                .owner_rx
                .lock()
                .unwrap()
                .take()
                .ok_or(VoiceRejection::Busy)?;
            Ok(futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            })
            .boxed())
        }
    }

    #[tokio::test]
    async fn mock_session_lifecycle_start_active_toggle_mute_stop() {
        let control = MockControl::new(None);
        let media = MockMedia::ok();
        let tracker = Arc::new(StopTracker::default());
        let tracked_control: Arc<dyn VoiceControlTransport> = Arc::new(TrackedControlTransport {
            inner: control.clone(),
            tracker: tracker.clone(),
        });

        let cancel = CancellationToken::new();
        let (event_tx, mut event_rx) = mpsc::channel(32);
        let (mute_tx, mute_rx) = watch::channel(false);

        let mut core = VoiceCore::default();
        core.begin_call(
            Some("dev-local".into()),
            Some("This device".into()),
            true,
            Instant::now(),
        );
        assert_eq!(core.voice_json()["phase"], "checking");

        let run_task = tokio::spawn(zeron_voice_session::run(
            tracked_control,
            media.clone(),
            parse_chat_config(None),
            Some("ember".into()),
            cancel.clone(),
            event_tx,
            mute_rx,
        ));

        // Wait until own() has attached and session is active
        control.push(VoiceEvent::Snapshot {
            snapshot: VoiceSnapshot {
                session_id: "sess-mock".into(),
                chat_id: "voice-orchestrator-mock".into(),
                generation: 1,
                phase: VoicePhase::Active,
                muted: false,
                playing: false,
                work: VoiceWork::Idle,
                reason: None,
                voice: Some("ember".into()),
                voices: vec!["ember".into(), "cove".into()],
            },
        });

        let snap_evt = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
            .await
            .unwrap()
            .unwrap();
        core.reduce_event(snap_evt, Instant::now(), now_unix_ms());
        assert_eq!(core.voice_json()["phase"], "active");
        assert_eq!(core.voice_json()["chatId"], "voice-orchestrator-mock");
        assert_eq!(core.voice_json()["voices"], json!(["ember", "cove"]));
        assert!(core.voice_json()["activeSinceMs"].as_u64().is_some());

        // Receive a Levels tick
        let levels_evt = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(levels_evt, VoiceEvent::Levels { .. }));
        core.reduce_event(levels_evt, Instant::now(), now_unix_ms());
        assert_eq!(core.voice_json()["speaking"], true);
        assert!(core.levels_json()["mic"].as_f64().unwrap() > 0.05);

        // Toggle mute and verify propagation to media endpoint + zeroed mic
        assert!(core.set_muted(true, Instant::now()));
        mute_tx.send_replace(true);
        assert_eq!(core.voice_json()["muted"], true);
        assert_eq!(core.levels_json()["mic"], 0.0);
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if media.muted_history.lock().unwrap().contains(&true) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // Stop call -> closes media, sends StopVoiceV2, plays end chime
        cancel.cancel();
        let run_result = tokio::time::timeout(Duration::from_secs(2), run_task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(run_result, Ok(()));
        assert!(media.closed.load(Ordering::SeqCst));
        tokio::time::timeout(Duration::from_secs(2), tracker.wait_for_stop())
            .await
            .unwrap();
        assert!(
            control
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|m| m == zeron_rpc::methods::STOP_VOICE_V2)
        );
        let play_end = core.finish(run_result, Instant::now());
        assert!(play_end);
        assert_eq!(core.voice_json()["phase"], "closed");
        assert_eq!(core.voice_json()["stageOpen"], false);
        assert_eq!(core.levels_json(), json!({ "mic": 0.0, "speaker": 0.0 }));
    }

    #[tokio::test]
    async fn mock_session_failure_surfaces_typed_voice_rejection() {
        for (control_err, media_err, expected) in [
            (
                Some(VoiceRejection::ChatgptRequired),
                None,
                "chatgptRequired",
            ),
            (
                None,
                Some(VoiceRejection::MicrophonePermissionDenied),
                "microphonePermissionDenied",
            ),
        ] {
            let control = MockControl::new(control_err);
            let media = match media_err {
                Some(err) => MockMedia::failing(err),
                None => MockMedia::ok(),
            };
            let (event_tx, _event_rx) = mpsc::channel(8);
            let (_mute_tx, mute_rx) = watch::channel(false);
            let mut core = VoiceCore::default();
            core.begin_call(Some("dev-local".into()), None, true, Instant::now());

            let result = zeron_voice_session::run(
                control,
                media.clone(),
                parse_chat_config(None),
                None,
                CancellationToken::new(),
                event_tx,
                mute_rx,
            )
            .await;
            assert!(result.is_err());
            assert!(media.closed.load(Ordering::SeqCst));
            let play_end = core.finish(result, Instant::now());
            assert!(!play_end);
            assert_eq!(core.voice_json()["phase"], "failed");
            assert_eq!(core.voice_json()["reason"], expected);
            assert_eq!(core.voice_json()["stageOpen"], false);
        }
    }

    #[test]
    fn voice_live_blocks_local_dictation_start() {
        let _guard = LiveTestGuard::set(true);
        assert!(is_live());
        assert_eq!(
            crate::dictation::start_error_for_test(),
            Err("voice_active".to_string())
        );
        drop(_guard);
        assert!(!is_live());
        assert_ne!(
            crate::dictation::start_error_for_test(),
            Err("voice_active".to_string())
        );
    }

    #[cfg(unix)]
    #[test]
    fn codex_discovery_prefers_standalone_voice_bundle_and_newest_semver() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let helper_rel = "codex-resources/voice/bin/codex-voice-host";

        let make_npm = |sub: &str, version: &str| {
            let bin = dir.path().join(sub).join("codex");
            std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
            std::fs::write(&bin, format!("#!/bin/sh\necho codex-cli {version}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        let make_standalone = |sub: &str, version: &str, with_helper: bool| {
            let root = dir.path().join(sub);
            let bin = root.join("bin/codex");
            std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
            std::fs::write(&bin, format!("#!/bin/sh\necho codex-cli {version}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(
                root.join("codex-package.json"),
                json!({ "layoutVersion": 1, "version": version }).to_string(),
            )
            .unwrap();
            if with_helper {
                let helper = root.join(helper_rel);
                std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
                std::fs::write(&helper, "").unwrap();
            }
            bin
        };

        // npm (newer) + standalone v0.160.0 + standalone v0.163.0 -> prefers standalone v0.163.0
        let npm_newer = make_npm("npm", "0.200.0");
        let stand_old = make_standalone("stand-old", "0.160.0", true);
        let stand_new = make_standalone("stand-new", "0.163.0", true);
        assert_eq!(
            select_best_codex_candidate(vec![npm_newer.clone(), stand_old, stand_new.clone()]),
            Some(stand_new)
        );

        // Lazy shim is rejected during gathering
        let shim_dir = dir.path().join("shim");
        std::fs::create_dir_all(&shim_dir).unwrap();
        let shim = shim_dir.join("codex");
        std::fs::write(&shim, "#!/bin/sh\n# ascii-lazy-harness codex\n").unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!is_runnable_candidate(&shim, DiscoveryPlatform::Unix));

        // CODEX_EXECUTABLE override is honored directly
        let lookup = |k: &str| match k {
            "CODEX_EXECUTABLE" => Some(npm_newer.as_os_str().to_os_string()),
            _ => None,
        };
        assert_eq!(
            resolve_codex_executable_with(&lookup, None, DiscoveryPlatform::Unix),
            Some(npm_newer)
        );

        // Login shell PATH is searched before bare system PATH (isolated from host /opt/homebrew)
        let login_dir = dir.path().join("from-login");
        let login_codex = make_standalone("from-login", "99.0.0", true);
        let lookup_bare = |k: &str| match k {
            "PATH" => Some(OsString::from("/usr/bin:/bin")),
            _ => None,
        };
        let gathered = gather_candidates(
            "codex",
            Vec::new(),
            &lookup_bare,
            Some(login_dir.join("bin").into_os_string()),
            DiscoveryPlatform::Unix,
        );
        assert_eq!(gathered.first(), Some(&login_codex));
        assert_eq!(
            resolve_codex_executable_with(
                &lookup_bare,
                Some(login_dir.join("bin").into_os_string()),
                DiscoveryPlatform::Unix,
            ),
            Some(login_codex)
        );
    }
}
