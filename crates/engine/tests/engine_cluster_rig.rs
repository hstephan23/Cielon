//! Environment-modeled multi-preset engine, Navigator lifecycle, RunJournal crash recovery,
//! update quiescence, and caller boundary integration rig.
//!
//! Uses `cielon_harness::scripted::ScriptedHarness` + `support::TestEngine` exclusively
//! (zero ad-hoc `impl Harness`, zero real external CLIs, zero real network).

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde_json::json;
use tokio::sync::{RwLock, mpsc};

use cielon_doc::{MessageStatus, SessionCommandPayload};
use cielon_engine::delegation::{NewTask, QueuedSlotCommand, Timing};
use cielon_engine::{EngineProfile, RunJournal, SteerOutcome};
use cielon_harness::Harness;
use cielon_harness::scripted::{Gate, ScriptedHarness, TurnScript};
use cielon_proto::{
    AccessMode, AgentEvent, ApiUsage, BackgroundTask, CompletionWake, DelegatedStatus,
    DelegationBaseline, DelegationMode, DoneStatus, HarnessId, MissionBoard, MissionRole,
    MissionStatus, MissionTask, MissionTaskStatus, NavigatorConfig, OrgShareRole, SandboxLevel,
    SessionHostKind, SessionStatus, ShareMember, ShareRole, ShareSummary, SharedPeerGrant,
    TaskIsolation, ToolCall, UserInputAnswer, UserInputQuestion,
};
use cielon_rpc::{Caller, RpcClient, RpcError, methods};

use support::{TestEngine, init_git_repo};

/// Serializes tests that temporarily adjust `CIELON_TURN_QUIESCE_MS` against concurrent tests
/// running gated turns in the same test binary.
static QUIESCE_ENV_LOCK: RwLock<()> = RwLock::const_new(());

struct QuiesceEnvGuard {
    prev_cielon: Option<std::ffi::OsString>,
    prev_zeron: Option<std::ffi::OsString>,
}

impl QuiesceEnvGuard {
    fn set(ms: u64) -> Self {
        let prev_cielon = std::env::var_os("CIELON_TURN_QUIESCE_MS");
        let prev_zeron = std::env::var_os("ZERON_TURN_QUIESCE_MS");
        unsafe {
            std::env::set_var("CIELON_TURN_QUIESCE_MS", ms.to_string());
            std::env::remove_var("ZERON_TURN_QUIESCE_MS");
        }
        Self {
            prev_cielon,
            prev_zeron,
        }
    }
}

impl Drop for QuiesceEnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev_cielon {
                Some(v) => std::env::set_var("CIELON_TURN_QUIESCE_MS", v),
                None => std::env::remove_var("CIELON_TURN_QUIESCE_MS"),
            }
            match &self.prev_zeron {
                Some(v) => std::env::set_var("ZERON_TURN_QUIESCE_MS", v),
                None => std::env::remove_var("ZERON_TURN_QUIESCE_MS"),
            }
        }
    }
}

fn session_started(harness: HarnessId, session_id: &str, cwd: &Path) -> AgentEvent {
    AgentEvent::SessionStarted {
        harness,
        model: format!("scripted-{}", harness.as_str()),
        tools: Vec::new(),
        cwd: cwd.to_string_lossy().into_owned(),
        session_id: session_id.to_owned(),
        assistant_message_id: format!("asst-{session_id}"),
    }
}

fn preset_factories() -> Vec<(&'static str, fn() -> ScriptedHarness)> {
    vec![
        ("claude", ScriptedHarness::as_claude),
        ("codex", ScriptedHarness::as_codex),
        ("antigravity", ScriptedHarness::as_acp_antigravity),
        ("grok", ScriptedHarness::as_acp_grok),
        ("opencode", ScriptedHarness::as_opencode),
        ("pi", ScriptedHarness::as_pi),
    ]
}

// ---------------------------------------------------------------------------
// 1. Multi-Preset Turn & Steering Matrix
// ---------------------------------------------------------------------------

#[tokio::test]
async fn multi_preset_turn_steering_stop_input_and_unrestorable_resume_matrix() {
    let _env_read = QUIESCE_ENV_LOCK.read().await;

    for (label, factory) in preset_factories() {
        let harness = Arc::new(factory());
        let harness_id = harness.id();
        let stops_in_place = harness.stops_turn_in_place();
        let engine = TestEngine::with_scripted(harness.clone());
        let work_dir = engine.dir.path().join(format!("work-{label}"));
        std::fs::create_dir_all(&work_dir).unwrap();

        // --- A. Multi-turn + mid-tool steer ---
        let chat_steer = format!("chat-steer-{label}");
        engine.create_chat(&chat_steer, Some(&work_dir));
        let tool_gate = Gate::new();
        let steer_done_gate = Gate::new();
        let steer_done_gate_clone = steer_done_gate.clone();

        harness.enqueue_turn(
            TurnScript::new()
                .emit(session_started(harness_id, &format!("sess-steer-{label}"), &work_dir))
                .emit_text(format!("[{label}] starting tool"))
                .emit(AgentEvent::ToolCall {
                    id: format!("tool-{label}-1"),
                    call: ToolCall::Exec {
                        command: "cargo check".into(),
                    },
                })
                .wait_for_gate(tool_gate.clone())
                .emit(AgentEvent::ToolResult {
                    id: format!("tool-{label}-1"),
                    is_error: false,
                    output: Some("ok".into()),
                    diff: None,
                    preview_paths: Vec::new(),
                    image_payloads: Vec::new(),
                    exit_code: Some(0),
                })
                .emit_text(format!("[{label}] turn1-complete"))
                .emit_done(DoneStatus::Completed)
                .on_steer(move |steer| {
                    let reply = format!("[{label}] steered-reply: {}", steer.prompt);
                    if steer.prompt.contains("follow-up") {
                        steer_done_gate_clone.open();
                    }
                    TurnScript::new()
                        .emit(AgentEvent::Steered {
                            assistant_message_id: None,
                            next_assistant_message_id: None,
                        })
                        .emit_text(reply)
                        .emit_done(DoneStatus::Completed)
                }),
        );

        let req1 = TestEngine::run_request("initial work", &work_dir, harness_id);
        engine
            .core
            .sessions
            .dispatch(&chat_steer, harness_id, req1, None)
            .await
            .unwrap_or_else(|e| panic!("{label}: initial dispatch failed: {e}"));

        // Wait until the harness is inside the open tool call.
        tokio::time::timeout(Duration::from_secs(5), tool_gate.wait_entered())
            .await
            .unwrap_or_else(|_| panic!("{label}: tool_gate never entered"));
        assert_eq!(
            engine.core.sessions.session_status(&chat_steer).map(|s| s.status),
            Some(SessionStatus::Working),
            "{label}: expected Working while tool open"
        );

        // Steer mid-tool, then release the tool gate so the steered turn runs on the live stream.
        let outcome = engine
            .core
            .sessions
            .steer(&chat_steer, "pivot mid-tool", None)
            .await
            .unwrap_or_else(|e| panic!("{label}: mid-tool steer failed: {e}"));
        assert_eq!(outcome, SteerOutcome::Accepted, "{label}: expected SteerOutcome::Accepted");
        tool_gate.open();

        engine
            .wait_until(Duration::from_secs(5), &format!("{label} mid-tool steer idle"), || {
                engine
                    .core
                    .sessions
                    .session_status(&chat_steer)
                    .is_some_and(|s| s.status == SessionStatus::Idle)
                    && engine
                        .assistant_texts(&chat_steer)
                        .iter()
                        .any(|(t, _)| t.contains("steered-reply: pivot mid-tool"))
            })
            .await;

        // Multi-turn follow-up on the same chat (routes onto parked live stream).
        let req2 = TestEngine::run_request("follow-up turn 2", &work_dir, harness_id);
        engine
            .core
            .sessions
            .dispatch(&chat_steer, harness_id, req2, None)
            .await
            .unwrap_or_else(|e| panic!("{label}: follow-up dispatch failed: {e}"));

        tokio::time::timeout(Duration::from_secs(5), steer_done_gate.wait())
            .await
            .unwrap_or_else(|_| panic!("{label}: follow-up turn never handled"));
        engine
            .wait_until(Duration::from_secs(5), &format!("{label} turn 2 idle"), || {
                engine
                    .core
                    .sessions
                    .session_status(&chat_steer)
                    .is_some_and(|s| s.status == SessionStatus::Idle)
                    && engine
                        .assistant_texts(&chat_steer)
                        .iter()
                        .any(|(t, _)| t.contains("steered-reply: follow-up turn 2"))
            })
            .await;

        assert!(
            harness
                .captured_steers()
                .iter()
                .any(|s| s.prompt.contains("pivot mid-tool")),
            "{label}: mid-tool steer must be recorded"
        );

        // --- B. stop_turn (in-place stop vs terminate-on-stop depending on preset caps) ---
        let chat_stop = format!("chat-stop-{label}");
        engine.create_chat(&chat_stop, Some(&work_dir));
        let stop_gate = Gate::new();

        harness.enqueue_turn(
            TurnScript::new()
                .emit(session_started(harness_id, &format!("sess-stop-{label}"), &work_dir))
                .emit_text(format!("[{label}] working before stop"))
                .wait_for_gate(stop_gate.clone())
                .on_stop_turn(|_| {
                    vec![AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    }]
                })
                .on_interrupt(|| {
                    vec![AgentEvent::Done {
                        status: DoneStatus::Interrupted,
                        result: None,
                        error: None,
                        session_id: None,
                    }]
                })
                .on_steer(move |steer| {
                    TurnScript::new()
                        .emit(AgentEvent::Steered {
                            assistant_message_id: None,
                            next_assistant_message_id: None,
                        })
                        .emit_text(format!("[{label}] post-stop: {}", steer.prompt))
                        .emit_done(DoneStatus::Completed)
                }),
        );
        // Fallback fresh turn for presets that terminate on stop_turn (e.g., Pi).
        if !stops_in_place {
            harness.enqueue_turn(TurnScript::completed(
                harness_id,
                format!("sess-post-stop-{label}"),
                format!("[{label}] post-stop: fresh after terminate"),
            ));
        }

        engine
            .core
            .sessions
            .dispatch(
                &chat_stop,
                harness_id,
                TestEngine::run_request("long operation", &work_dir, harness_id),
                None,
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), stop_gate.wait_entered())
            .await
            .unwrap_or_else(|_| panic!("{label}: stop_gate never entered"));

        let stopped = engine
            .core
            .sessions
            .stop_turn(&chat_stop)
            .await
            .unwrap_or_else(|e| panic!("{label}: stop_turn failed: {e}"));
        assert!(stopped, "{label}: stop_turn must report true");
        engine
            .wait_until(Duration::from_secs(5), &format!("{label} post-stop idle"), || {
                !engine.core.sessions.turn_in_flight(&chat_stop)
                    && engine
                        .core
                        .sessions
                        .session_status(&chat_stop)
                        .is_some_and(|s| s.status == SessionStatus::Idle)
            })
            .await;

        if stops_in_place {
            assert!(
                engine.core.sessions.has_run(&chat_stop),
                "{label}: preset with stops_turn_in_place=true should keep live parked run"
            );
        } else {
            assert!(
                !engine.core.sessions.has_run(&chat_stop),
                "{label}: preset with stops_turn_in_place=false should terminate run on stop_turn"
            );
        }

        // Verify the chat remains usable after stop_turn.
        engine
            .core
            .sessions
            .dispatch(
                &chat_stop,
                harness_id,
                TestEngine::run_request("fresh after terminate", &work_dir, harness_id),
                None,
            )
            .await
            .unwrap();
        engine
            .wait_until(Duration::from_secs(5), &format!("{label} post-stop recovery"), || {
                engine
                    .core
                    .sessions
                    .session_status(&chat_stop)
                    .is_some_and(|s| s.status == SessionStatus::Idle)
                    && engine
                        .assistant_texts(&chat_stop)
                        .iter()
                        .any(|(t, _)| t.contains("post-stop:"))
            })
            .await;

        // --- C. request_input ---
        let chat_input = format!("chat-input-{label}");
        engine.create_chat(&chat_input, Some(&work_dir));
        let question = UserInputQuestion {
            id: "q-confirm".into(),
            header: "Confirm".into(),
            question: format!("Proceed for {label}?"),
            options: vec!["Proceed".into(), "Cancel".into()],
            multi_select: false,
            prefill: None,
            multiline: false,
            note: None,
        };
        harness.enqueue_turn(
            TurnScript::new()
                .emit(session_started(harness_id, &format!("sess-input-{label}"), &work_dir))
                .request_input_then(vec![question], move |answers| {
                    let chosen = answers
                        .first()
                        .and_then(|a| a.labels.first())
                        .cloned()
                        .unwrap_or_default();
                    vec![
                        AgentEvent::TextDelta {
                            text: format!("[{label}] answered={chosen}"),
                        },
                        AgentEvent::Done {
                            status: DoneStatus::Completed,
                            result: None,
                            error: None,
                            session_id: Some(format!("sess-input-{label}")),
                        },
                    ]
                }),
        );

        let (_replay, mut sub_rx) = engine.core.sessions.subscribe(&chat_input, 0).unwrap();
        engine
            .core
            .sessions
            .dispatch(
                &chat_input,
                harness_id,
                TestEngine::run_request("ask confirmation", &work_dir, harness_id),
                None,
            )
            .await
            .unwrap();

        let request_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = sub_rx.recv().await.expect("session event stream open");
                if let AgentEvent::InputRequested { request_id, .. } = ev.event {
                    return request_id;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{label}: never received InputRequested"));

        engine
            .wait_status(&chat_input, SessionStatus::AwaitingInput, Duration::from_secs(5))
            .await;

        let responded = engine
            .core
            .sessions
            .respond_input(
                &chat_input,
                &request_id,
                vec![UserInputAnswer {
                    question_id: "q-confirm".into(),
                    labels: vec!["Proceed".into()],
                }],
            )
            .unwrap();
        assert!(responded, "{label}: respond_input must resolve pending question");

        engine
            .wait_until(Duration::from_secs(5), &format!("{label} input resolved idle"), || {
                engine
                    .core
                    .sessions
                    .session_status(&chat_input)
                    .is_some_and(|s| s.status == SessionStatus::Idle)
                    && engine
                        .assistant_texts(&chat_input)
                        .iter()
                        .any(|(t, _)| t.contains(&format!("[{label}] answered=Proceed")))
            })
            .await;
        assert_eq!(
            harness.captured_input_answers().len(),
            1,
            "{label}: captured_input_answers must record answer"
        );

        // --- D. fail_resume_unrestorable (hard run-start rejection) + stream-level auto-retry ---
        let chat_resume_err = format!("chat-resume-err-{label}");
        engine.create_chat(&chat_resume_err, Some(&work_dir));
        let stale_id = format!("stale-sess-{label}");
        harness.enqueue_turn(TurnScript::completed(
            harness_id,
            stale_id.clone(),
            format!("[{label}] initial session established"),
        ));
        harness.enqueue_turn(
            TurnScript::new().fail_resume_unrestorable(format!("Session not found: {stale_id}")),
        );

        engine
            .core
            .sessions
            .dispatch(
                &chat_resume_err,
                harness_id,
                TestEngine::run_request("turn 1 establish", &work_dir, harness_id),
                None,
            )
            .await
            .unwrap();
        engine
            .wait_until(Duration::from_secs(5), &format!("{label} turn 1 exited"), || {
                !engine.core.sessions.has_run(&chat_resume_err)
                    && engine
                        .core
                        .sessions
                        .session_status(&chat_resume_err)
                        .is_some_and(|s| s.status == SessionStatus::Idle)
            })
            .await;

        engine
            .core
            .sessions
            .dispatch(
                &chat_resume_err,
                harness_id,
                TestEngine::run_request("turn 2 stale resume", &work_dir, harness_id),
                None,
            )
            .await
            .unwrap();
        engine
            .wait_status(&chat_resume_err, SessionStatus::Errored, Duration::from_secs(5))
            .await;

        let reqs = harness.captured_requests();
        let last_req = reqs.last().expect("recorded resume request");
        assert_eq!(
            last_req.resume.as_deref(),
            Some(stale_id.as_str()),
            "{label}: turn 2 must inject remembered session_id for resume"
        );
        assert!(
            engine
                .assistant_texts(&chat_resume_err)
                .iter()
                .any(|(t, _)| t.contains("Session not found")),
            "{label}: transcript must surface unrestorable session error"
        );

        // Stream-level unrestorable Done(Errored) before SessionStarted auto-retries with resume=None.
        let chat_resume_retry = format!("chat-resume-retry-{label}");
        engine.create_chat(&chat_resume_retry, Some(&work_dir));
        let retry_stale_id = format!("retry-stale-{label}");
        harness.enqueue_turn(TurnScript::completed(
            harness_id,
            retry_stale_id.clone(),
            "before expiry",
        ));
        harness.enqueue_turn(TurnScript::new().emit(AgentEvent::Done {
            status: DoneStatus::Errored,
            result: None,
            error: Some("Session not found".into()),
            session_id: None,
        }));
        harness.enqueue_turn(TurnScript::completed(
            harness_id,
            format!("fresh-sess-{label}"),
            format!("[{label}] fresh retry succeeded"),
        ));

        engine
            .core
            .sessions
            .dispatch(
                &chat_resume_retry,
                harness_id,
                TestEngine::run_request("seed session", &work_dir, harness_id),
                None,
            )
            .await
            .unwrap();
        engine
            .wait_until(Duration::from_secs(5), &format!("{label} seed exited"), || {
                !engine.core.sessions.has_run(&chat_resume_retry)
                    && engine
                        .core
                        .sessions
                        .session_status(&chat_resume_retry)
                        .is_some_and(|s| s.status == SessionStatus::Idle)
            })
            .await;

        let req_count_before = harness.captured_requests().len();
        engine
            .core
            .sessions
            .dispatch(
                &chat_resume_retry,
                harness_id,
                TestEngine::run_request("trigger auto fresh retry", &work_dir, harness_id),
                None,
            )
            .await
            .unwrap();
        engine
            .wait_until(
                Duration::from_secs(5),
                &format!("{label} auto fresh retry completed"),
                || {
                    engine
                        .assistant_texts(&chat_resume_retry)
                        .iter()
                        .any(|(t, _)| t.contains("fresh retry succeeded"))
                        && engine
                            .core
                            .sessions
                            .session_status(&chat_resume_retry)
                            .is_some_and(|s| s.status == SessionStatus::Idle)
                },
            )
            .await;
        let retry_reqs = harness.captured_requests();
        assert!(
            retry_reqs.len() >= req_count_before + 2,
            "{label}: expected stale attempt + fresh retry"
        );
        assert_eq!(
            retry_reqs[req_count_before].resume.as_deref(),
            Some(retry_stale_id.as_str()),
            "{label}: first attempt should pass stale resume id"
        );
        assert_eq!(
            retry_reqs[req_count_before + 1].resume,
            None,
            "{label}: automatic retry must drop rejected resume id"
        );

        engine.shutdown().await;
    }
}

// ---------------------------------------------------------------------------
// 2. Navigator Delegation Lifecycle & Stall Watchdog
// ---------------------------------------------------------------------------

#[tokio::test]
async fn navigator_stall_watchdog_detects_wedged_worker_despite_active_heartbeats() {
    let _env_read = QUIESCE_ENV_LOCK.read().await;

    let worker_gate = Gate::new();
    let harness = Arc::new(
        ScriptedHarness::as_claude()
            .with_id(HarnessId::Mock)
            // Turn 1: worker run that emits SessionStarted + initial text, then hangs (zero stream progress).
            .push_turn(
                TurnScript::new()
                    .emit(AgentEvent::SessionStarted {
                        harness: HarnessId::Mock,
                        model: "scripted-mock".into(),
                        tools: Vec::new(),
                        cwd: String::new(),
                        session_id: "sess-worker-stall".into(),
                        assistant_message_id: "a-worker-stall".into(),
                    })
                    .emit_text("worker started, now wedged...")
                    .wait_for_gate(worker_gate.clone())
                    .emit_done(DoneStatus::Completed),
            )
            // Turn 2: Navigator receives the Anomaly wake turn from Supervisor!
            .push_turn(TurnScript::completed(
                HarnessId::Mock,
                "sess-nav-anomaly",
                "acknowledged stall anomaly",
            )),
    );

    let engine = TestEngine::with_scripted(harness.clone());
    let work_dir = engine.dir.path().join("nav-stall-repo");
    std::fs::create_dir_all(&work_dir).unwrap();

    // Speed up delegation supervisor ticks and lower stall timeout to 30s.
    engine.core.sessions.delegations().set_timing(Timing {
        coalesce: Duration::from_millis(50),
        question_grace: Duration::from_millis(100),
        tick: Duration::from_millis(50),
        reply_local: Duration::from_secs(2),
        reply_remote: Duration::from_secs(2),
    });
    let mut nav_settings = engine.core.navigator.settings();
    nav_settings.stall_timeout_secs = 30;
    engine.core.navigator.set_settings(nav_settings).unwrap();

    engine.create_navigator("nav-stall", &work_dir, HarnessId::Mock, None);
    let worker_cfg = TestEngine::chat_config(
        HarnessId::Mock,
        SandboxLevel::WorkspaceWrite,
        AccessMode::FullAccess,
    );
    engine.create_subagent("worker-stall", "nav-stall", Some(&work_dir), Some(worker_cfg));

    // Publish Mission Board via real RPC.
    let board = MissionBoard {
        mission_id: "m-stall".into(),
        status: MissionStatus::Active,
        tasks: vec![MissionTask {
            id: "t-stall".into(),
            title: "Long-running worker".into(),
            role: MissionRole::Implementer,
            isolation: TaskIsolation::Shared,
            status: MissionTaskStatus::Running,
            worker_chat_id: Some("worker-stall".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    engine
        .rpc_value(
            methods::UPSERT_MISSION_BOARD,
            json!({
                "chatId": "nav-stall",
                "board": board,
            }),
        )
        .await
        .expect("upsert mission board");

    // Dispatch live worker and register delegation on Navigator.
    engine
        .core
        .sessions
        .dispatch(
            "worker-stall",
            HarnessId::Mock,
            TestEngine::run_request("do heavy work", &work_dir, HarnessId::Mock),
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), worker_gate.wait_entered())
        .await
        .expect("worker entered gate");

    let task = engine
        .core
        .sessions
        .delegations()
        .register(NewTask {
            parent_chat_id: "nav-stall".into(),
            parent_turn_id: "turn-nav-1".into(),
            child_chat_id: "worker-stall".into(),
            target_device_id: engine.device_id().to_owned(),
            message_id: "msg-worker-1".into(),
            harness: HarnessId::Mock,
            model: None,
            title: "Long-running worker".into(),
            mode: DelegationMode::Async,
            completion_wake: CompletionWake::Always,
            baseline: DelegationBaseline::default(),
        })
        .unwrap();

    // Wait for background Supervisor to observe the worker as Running.
    engine
        .wait_until(Duration::from_secs(5), "delegation Running", || {
            engine
                .core
                .sessions
                .delegations()
                .of_parent("nav-stall")
                .into_iter()
                .any(|t| t.task_id == task.task_id && t.status == DelegatedStatus::Running)
        })
        .await;

    // Backdate real stream progress (`last_activity_at`) past `stall_timeout_secs`,
    // then fire active 25s heartbeats (`sessions.heartbeat`) so `session.updated_at` stays fresh!
    let stale_at = Utc::now() - chrono::Duration::seconds(95);
    engine
        .core
        .sessions
        .set_last_activity_at_for_test("worker-stall", stale_at);
    engine.core.sessions.heartbeat("worker-stall");

    let status_after_hb = engine
        .core
        .sessions
        .session_status("worker-stall")
        .expect("worker session exists");
    assert!(
        (Utc::now() - status_after_hb.updated_at).num_seconds().abs() <= 5,
        "heartbeat must keep Session.updated_at fresh"
    );
    assert_eq!(
        engine.core.sessions.last_activity_at("worker-stall"),
        Some(stale_at),
        "heartbeat must NOT advance last_activity_at"
    );

    engine.core.sessions.delegations().nudge();

    // Verify the live background Supervisor detects the stall and wakes Navigator with Anomaly notice!
    engine
        .wait_until(
            Duration::from_secs(5),
            "Navigator receives stall anomaly wake",
            || {
                // Keep firing heartbeats while waiting to prove active heartbeats never suppress stall detection.
                engine.core.sessions.heartbeat("worker-stall");
                harness.captured_requests().iter().any(|r| {
                    r.prompt.contains("worker-stall")
                        || r.prompt.to_ascii_lowercase().contains("stalled")
                        || r.prompt.to_ascii_lowercase().contains("anomaly")
                })
            },
        )
        .await;

    let wake_req = harness
        .captured_requests()
        .into_iter()
        .find(|r| r.prompt.contains("worker-stall") || r.prompt.to_ascii_lowercase().contains("stalled"))
        .expect("Navigator anomaly wake prompt captured");
    assert!(
        wake_req.prompt.contains("Long-running worker") || wake_req.prompt.contains("worker-stall"),
        "anomaly wake must reference stalled worker: {}",
        wake_req.prompt
    );

    worker_gate.open();
    engine
        .wait_status("worker-stall", SessionStatus::Idle, Duration::from_secs(5))
        .await;
    engine.shutdown().await;
}

#[tokio::test]
async fn discard_mission_task_cancels_awaiting_slot_so_it_never_promotes_when_slots_free() {
    let _env_read = QUIESCE_ENV_LOCK.read().await;

    let active_gate = Gate::new();
    let harness = Arc::new(
        ScriptedHarness::as_claude()
            .with_id(HarnessId::Mock)
            .push_turn(
                TurnScript::new()
                    .emit(AgentEvent::SessionStarted {
                        harness: HarnessId::Mock,
                        model: "scripted-mock".into(),
                        tools: Vec::new(),
                        cwd: String::new(),
                        session_id: "sess-w1".into(),
                        assistant_message_id: "a-w1".into(),
                    })
                    .emit_text("worker-1 occupying slot")
                    .wait_for_gate(active_gate.clone())
                    .emit_done(DoneStatus::Completed),
            )
            // Any unexpected launch of worker-2 would consume this turn and record its prompt.
            .with_default_turn(|req, idx| {
                TurnScript::completed(
                    HarnessId::Mock,
                    format!("sess-unexpected-{idx}"),
                    format!("ran: {}", req.prompt),
                )
            }),
    );

    let engine = TestEngine::with_scripted(harness.clone());
    let work_dir = engine.dir.path().join("nav-slot-cancel");
    std::fs::create_dir_all(&work_dir).unwrap();

    engine.core.sessions.delegations().set_timing(Timing {
        coalesce: Duration::from_millis(40),
        question_grace: Duration::from_millis(50),
        tick: Duration::from_millis(40),
        reply_local: Duration::from_secs(2),
        reply_remote: Duration::from_secs(2),
    });

    let nav_cfg = NavigatorConfig {
        max_concurrent_workers: Some(1),
        ..Default::default()
    };
    engine.create_navigator("nav-slots", &work_dir, HarnessId::Mock, Some(nav_cfg));
    let worker_cfg = TestEngine::chat_config(
        HarnessId::Mock,
        SandboxLevel::WorkspaceWrite,
        AccessMode::FullAccess,
    );
    engine.create_subagent("worker-active", "nav-slots", Some(&work_dir), Some(worker_cfg.clone()));
    engine.create_subagent("worker-queued", "nav-slots", Some(&work_dir), Some(worker_cfg));

    // Start worker-active with matching message_id ("m-active") so delegation finalizer matches the transcript reply.
    engine
        .core
        .sessions
        .dispatch(
            "worker-active",
            HarnessId::Mock,
            TestEngine::run_request("occupy slot 1", &work_dir, HarnessId::Mock),
            Some("m-active".into()),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), active_gate.wait_entered())
        .await
        .expect("worker-active entered gate");

    let active_del = engine
        .core
        .sessions
        .delegations()
        .register(NewTask {
            parent_chat_id: "nav-slots".into(),
            parent_turn_id: "turn-1".into(),
            child_chat_id: "worker-active".into(),
            target_device_id: engine.device_id().to_owned(),
            message_id: "m-active".into(),
            harness: HarnessId::Mock,
            model: None,
            title: "Active task".into(),
            mode: DelegationMode::Async,
            completion_wake: CompletionWake::Always,
            baseline: DelegationBaseline::default(),
        })
        .unwrap();

    // Queue worker-queued as awaiting_slot with an attached Run command.
    let queued_del = engine
        .core
        .sessions
        .delegations()
        .register_with_slot(
            NewTask {
                parent_chat_id: "nav-slots".into(),
                parent_turn_id: "turn-1".into(),
                child_chat_id: "worker-queued".into(),
                target_device_id: engine.device_id().to_owned(),
                message_id: "m-queued".into(),
                harness: HarnessId::Mock,
                model: None,
                title: "Queued task".into(),
                mode: DelegationMode::Async,
                completion_wake: CompletionWake::Always,
                baseline: DelegationBaseline::default(),
            },
            true,
        )
        .unwrap();
    assert!(
        engine
            .core
            .sessions
            .delegations()
            .attach_slot_command(
                "nav-slots",
                &queued_del.task_id,
                QueuedSlotCommand {
                    child_chat_id: "worker-queued".into(),
                    payload: SessionCommandPayload::Run {
                        request: TestEngine::run_request(
                            "MUST_NEVER_PROMOTE_QUEUED_WORKER",
                            &work_dir,
                            HarnessId::Mock,
                        ),
                        message_id: "m-queued".into(),
                    },
                    mission_owner_id: Some("nav-slots".into()),
                    mission_task_id: Some("mt-queued".into()),
                    is_reviewer: false,
                    origin_user_id: None,
                    origin_share_chat_id: None,
                },
            )
            .unwrap()
    );

    let board = MissionBoard {
        mission_id: "m-slots".into(),
        status: MissionStatus::Active,
        tasks: vec![
            MissionTask {
                id: "mt-active".into(),
                title: "Active task".into(),
                role: MissionRole::Implementer,
                isolation: TaskIsolation::Shared,
                status: MissionTaskStatus::Running,
                worker_chat_id: Some("worker-active".into()),
                ..Default::default()
            },
            MissionTask {
                id: "mt-queued".into(),
                title: "Queued task".into(),
                role: MissionRole::Implementer,
                isolation: TaskIsolation::Shared,
                status: MissionTaskStatus::Planned,
                worker_chat_id: Some("worker-queued".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    engine.core.doc_host.set_mission_board("nav-slots", &board).unwrap();

    // Wait for active delegation to reach Running.
    engine
        .wait_until(Duration::from_secs(5), "active delegation Running", || {
            engine
                .core
                .sessions
                .delegations()
                .of_parent("nav-slots")
                .into_iter()
                .any(|t| t.task_id == active_del.task_id && t.status == DelegatedStatus::Running)
        })
        .await;

    // Discard mt-queued BEFORE slot 1 frees up.
    let reply = engine
        .rpc_value(
            methods::DISCARD_MISSION_TASK,
            json!({
                "chatId": "nav-slots",
                "taskId": "mt-queued",
                "reason": "no longer needed",
            }),
        )
        .await
        .expect("discard_mission_task");
    assert_eq!(reply["ok"], true, "{reply}");

    let updated = engine
        .core
        .sessions
        .delegations()
        .of_parent("nav-slots")
        .into_iter()
        .find(|t| t.task_id == queued_del.task_id)
        .expect("queued delegation record exists");
    assert_eq!(updated.status, DelegatedStatus::Cancelled);
    assert!(!updated.awaiting_slot);
    assert!(
        engine
            .core
            .sessions
            .delegations()
            .promote_slot_task(&queued_del.task_id)
            .is_none(),
        "cancelled awaiting_slot task must not promote"
    );

    // Now finish worker-active so concurrency slots free up completely!
    active_gate.open();
    engine
        .wait_until(Duration::from_secs(5), "active delegation Completed", || {
            engine
                .core
                .sessions
                .delegations()
                .of_parent("nav-slots")
                .into_iter()
                .any(|t| t.task_id == active_del.task_id && t.status == DelegatedStatus::Completed)
        })
        .await;

    // Nudge supervisor and give it several tick cycles; worker-queued MUST NEVER launch!
    engine.core.sessions.delegations().nudge();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        !harness
            .captured_requests()
            .iter()
            .any(|r| r.prompt.contains("MUST_NEVER_PROMOTE_QUEUED_WORKER")),
        "discarded awaiting_slot worker must never launch after slot frees up: {:?}",
        harness
            .captured_requests()
            .iter()
            .map(|r| &r.prompt)
            .collect::<Vec<_>>()
    );
    assert!(
        engine.core.sessions.session_status("worker-queued").is_none(),
        "worker-queued must never have started a session"
    );

    engine.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn dispatch_fleet_role_cleans_up_child_chat_and_worktree_lease_on_guardrail_failure() {
    let _env_read = QUIESCE_ENV_LOCK.read().await;

    let harness = Arc::new(
        ScriptedHarness::as_claude()
            .with_id(HarnessId::Mock)
            // Turn 1 on Navigator emits real ApiUsage exceeding soft_budget_usd ($1.50 > $0.50).
            .push_turn(
                TurnScript::new()
                    .emit(AgentEvent::SessionStarted {
                        harness: HarnessId::Mock,
                        model: "scripted-mock".into(),
                        tools: Vec::new(),
                        cwd: String::new(),
                        session_id: "sess-budget".into(),
                        assistant_message_id: "a-budget".into(),
                    })
                    .emit(AgentEvent::ApiUsage {
                        model: "scripted-mock".into(),
                        usage: ApiUsage {
                            input: 1000,
                            output: 1000,
                            cost_nanos: 1_500_000_000, // $1.50
                            ..Default::default()
                        },
                    })
                    .emit_text("budget spent")
                    .emit_done(DoneStatus::Completed),
            ),
    );

    let engine = TestEngine::with_scripted(harness.clone());
    let repo_dir = engine.dir.path().canonicalize().unwrap().join("fleet-repo");
    init_git_repo(&repo_dir);

    let mut settings = engine.core.navigator.settings();
    settings.soft_budget_usd = Some(0.50);
    engine.core.navigator.set_settings(settings).unwrap();

    engine.create_navigator("nav-fleet-clean", &repo_dir, HarnessId::Mock, None);

    // Run a real Navigator turn to record $1.50 API usage in workspace state.
    engine
        .core
        .sessions
        .dispatch(
            "nav-fleet-clean",
            HarnessId::Mock,
            TestEngine::run_request("spend budget", &repo_dir, HarnessId::Mock),
            None,
        )
        .await
        .unwrap();
    engine
        .wait_until(Duration::from_secs(5), "Navigator usage recorded", || {
            engine
                .core
                .sessions
                .session_status("nav-fleet-clean")
                .is_some_and(|s| s.status == SessionStatus::Idle)
                && engine
                    .core
                    .workspace
                    .chat("nav-fleet-clean")
                    .ok()
                    .flatten()
                    .and_then(|c| c.api_usage)
                    .is_some_and(|u| {
                        u.models.values().map(|m| m.cost_nanos).sum::<u64>() >= 1_500_000_000
                    })
        })
        .await;

    // DISPATCH_FLEET_ROLE for a writer role provisions pool slot-1 & child_chat_id,
    // then hits SoftBudget guardrail -> must archive child_chat_id AND reclaim slot-1!
    let err = engine
        .rpc_value(
            methods::DISPATCH_FLEET_ROLE,
            json!({
                "parentChatId": "nav-fleet-clean",
                "role": "implementer",
                "prompt": "build new module",
            }),
        )
        .await
        .expect_err("SoftBudget guardrail must reject DISPATCH_FLEET_ROLE");
    assert!(
        err.to_string().to_ascii_lowercase().contains("guardrail")
            || err.to_string().to_ascii_lowercase().contains("budget"),
        "expected guardrail rejection, got: {err}"
    );

    // Orphaned child_chat_id must be archived (never left active).
    let children: Vec<_> = engine
        .core
        .workspace
        .read_chats()
        .unwrap()
        .into_iter()
        .filter(|c| c.parent_chat_id.as_deref() == Some("nav-fleet-clean"))
        .collect();
    assert_eq!(children.len(), 1, "expected exactly one attempted specialist child");
    assert!(
        children[0].archived,
        "failed DISPATCH_FLEET_ROLE must archive its orphaned child_chat_id"
    );

    // Worktree pool slot-1 must have been reclaimed (NOT leaked to slot-2).
    let (next_wt, _) = engine
        .core
        .repos
        .create_navigator_worktree(&repo_dir, "main")
        .await
        .unwrap();
    assert!(
        Path::new(&next_wt.path).ends_with(".slots/slot-1"),
        "reclaimed slot-1 must be immediately reused instead of leaking to slot-2: {}",
        next_wt.path
    );

    engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 3. RunJournal & TurnQuiesce Crash-Recovery Matrix
// ---------------------------------------------------------------------------

#[tokio::test]
async fn run_journal_and_turn_quiesce_crash_recovery_matrix() {
    let _env_write = QUIESCE_ENV_LOCK.write().await;
    let _quiesce_guard = QuiesceEnvGuard::set(250);

    // --- Case A: Quiesced turn hard-drop -> reboot on SAME TempDir must NOT falsely revive ---
    {
        let tmp = tempfile::tempdir().unwrap();
        let engine_dir = tmp.path().join("engine-quiesce");
        let work_dir = tmp.path().join("work-quiesce");
        std::fs::create_dir_all(&work_dir).unwrap();
        let chat_id = "chat-crash-quiesced";
        let journals_dir = EngineProfile::local(&engine_dir)
            .unwrap()
            .store_root()
            .join("journals");

        let engine_dir_phase1 = engine_dir.clone();
        let work_dir_phase1 = work_dir.clone();
        let journals_dir_phase1 = journals_dir.clone();
        tokio::task::spawn_blocking(move || {
            let rt1 = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();

            rt1.block_on(async {
                let h1 = Arc::new(
                    ScriptedHarness::as_mock()
                        .with_deterministic_turn_end(false)
                        .with_authoritative_prompt_end(false)
                        .push_turn(
                            TurnScript::new()
                                .emit(session_started(HarnessId::Mock, "sess-q1", &work_dir_phase1))
                                .emit_text("quiesced response without Done")
                                .hang_forever(),
                        ),
                );
                let (core1, _reg1) = TestEngine::builder()
                    .with_scripted(h1)
                    .build_in(engine_dir_phase1);
                let cfg = TestEngine::chat_config(
                    HarnessId::Mock,
                    SandboxLevel::WorkspaceWrite,
                    AccessMode::FullAccess,
                );
                core1
                    .workspace
                    .create_chat_hosted(
                        chat_id,
                        None,
                        Some(&core1.device_id),
                        None,
                        Some(cfg),
                        Some(work_dir_phase1.to_string_lossy().into_owned()),
                        None,
                        None,
                    )
                    .unwrap();

                core1
                    .sessions
                    .dispatch(
                        chat_id,
                        HarnessId::Mock,
                        TestEngine::run_request("run until quiesce", &work_dir_phase1, HarnessId::Mock),
                        None,
                    )
                    .await
                    .unwrap();

                // Wait for TurnQuiesce watchdog to settle the missing-Done turn to Idle.
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let idle = core1
                            .sessions
                            .session_status(chat_id)
                            .is_some_and(|s| s.status == SessionStatus::Idle);
                        if idle && !core1.sessions.turn_in_flight(chat_id) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                })
                .await
                .expect("quiesce settled turn to Idle");

                // Ensure transcript and journal flushed before simulated hard crash.
                core1.doc_host.flush_all();
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        if let Ok(j) = RunJournal::open(&journals_dir_phase1)
                            && let Ok(events) = j.replay(chat_id, 0)
                            && matches!(
                                events.last(),
                                Some((_, AgentEvent::Done { status: DoneStatus::Completed, .. }))
                            )
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .expect("quiesced Done flushed to RunJournal");

                // Hard-drop EngineCore WITHOUT calling shutdown()!
                drop(core1);
            });
            rt1.shutdown_timeout(Duration::from_millis(200));
        })
        .await
        .expect("phase 1 quiesce crash thread joined");

        // Verify journal has NO stale session before reboot.
        let pre_journal = RunJournal::open(&journals_dir).unwrap();
        assert!(
            !pre_journal.stale_sessions().unwrap().contains(&chat_id.to_owned()),
            "quiesced turn must not be marked stale in RunJournal"
        );
        drop(pre_journal);

        // Reboot a brand-new EngineCore against the EXACT SAME TempDir.
        let h2 = Arc::new(
            ScriptedHarness::as_claude()
                .with_id(HarnessId::Mock)
                .push_turn(TurnScript::completed(
                    HarnessId::Mock,
                    "sess-should-not-run",
                    "FALSE REVIVAL",
                )),
        );
        let (core2, _reg2) = TestEngine::builder()
            .with_scripted(h2.clone())
            .build_in(engine_dir.clone());
        // Unblock recover_stale()'s `ipc_port_ready()` wait immediately in this in-process rig.
        core2.sessions.set_no_ipc_port();

        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(
            h2.captured_requests().is_empty(),
            "finished quiesced turn must NOT be falsely revived after crash reboot: {:?}",
            h2.captured_requests()
        );
        assert_eq!(
            core2.sessions.recover_stale().unwrap(),
            0,
            "recover_stale must find zero stale sessions for quiesced turn"
        );
        let entries = core2
            .doc_host
            .open(chat_id)
            .unwrap()
            .doc()
            .read_entries()
            .unwrap();
        assert!(
            entries.iter().any(|e| {
                e.status == Some(MessageStatus::Complete)
                    && e.parts.iter().any(|p| {
                        matches!(p, cielon_doc::MessagePart::Text { text, .. } if text.contains("quiesced response without Done"))
                    })
            }),
            "quiesced assistant message must remain intact as Complete after reboot"
        );

        core2.shutdown().await;
    }

    // --- Case B: Mid-turn hard-drop -> reboot on SAME TempDir cleanly recovers interrupted run ---
    {
        let tmp = tempfile::tempdir().unwrap();
        let engine_dir = tmp.path().join("engine-midturn");
        let work_dir = tmp.path().join("work-midturn");
        std::fs::create_dir_all(&work_dir).unwrap();
        let chat_id = "chat-crash-midturn";

        let journals_dir = EngineProfile::local(&engine_dir)
            .unwrap()
            .store_root()
            .join("journals");

        let engine_dir_phase1 = engine_dir.clone();
        let work_dir_phase1 = work_dir.clone();
        let journals_dir_phase1 = journals_dir.clone();
        tokio::task::spawn_blocking(move || {
            let rt1 = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();

            rt1.block_on(async {
                let mid_gate = Gate::new();
                let h1 = Arc::new(
                    ScriptedHarness::as_claude()
                        .with_id(HarnessId::Mock)
                        .push_turn(
                            TurnScript::new()
                                .emit(session_started(HarnessId::Mock, "sess-mid-1", &work_dir_phase1))
                                .emit_text("partial work before crash")
                                // Open tool call ensures TurnQuiesce cannot fire while mid-turn.
                                .emit(AgentEvent::ToolCall {
                                    id: "tool-mid-1".into(),
                                    call: ToolCall::Exec {
                                        command: "sleep 60".into(),
                                    },
                                })
                                .wait_for_gate(mid_gate.clone())
                                .emit_done(DoneStatus::Completed),
                        ),
                );
                let (core1, _reg1) = TestEngine::builder()
                    .with_scripted(h1)
                    .build_in(engine_dir_phase1);
                let cfg = TestEngine::chat_config(
                    HarnessId::Mock,
                    SandboxLevel::WorkspaceWrite,
                    AccessMode::FullAccess,
                );
                core1
                    .workspace
                    .create_chat_hosted(
                        chat_id,
                        None,
                        Some(&core1.device_id),
                        None,
                        Some(cfg),
                        Some(work_dir_phase1.to_string_lossy().into_owned()),
                        None,
                        None,
                    )
                    .unwrap();

                core1
                    .sessions
                    .dispatch(
                        chat_id,
                        HarnessId::Mock,
                        TestEngine::run_request("finish interrupted task", &work_dir_phase1, HarnessId::Mock),
                        None,
                    )
                    .await
                    .unwrap();

                tokio::time::timeout(Duration::from_secs(5), mid_gate.wait_entered())
                    .await
                    .expect("mid-turn reached gate");

                // Wait for partial streaming output to hit both journal and SQLite doc before crash.
                core1.doc_host.flush_all();
                tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        if let Ok(j) = RunJournal::open(&journals_dir_phase1)
                            && let Ok(events) = j.replay(chat_id, 0)
                            && events
                                .iter()
                                .any(|(_, e)| matches!(e, AgentEvent::ToolCall { .. }))
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .expect("mid-turn events flushed to RunJournal");
                core1.doc_host.flush_all();

                // Hard-drop EngineCore mid-turn WITHOUT calling shutdown()!
                drop(core1);
            });
            rt1.shutdown_timeout(Duration::from_millis(200));
        })
        .await
        .expect("phase 1 mid-turn crash thread joined");

        // Before reboot, RunJournal MUST flag this chat as stale (no Done recorded!).
        let pre_journal = RunJournal::open(&journals_dir).unwrap();
        assert!(
            pre_journal.stale_sessions().unwrap().contains(&chat_id.to_owned()),
            "mid-turn hard drop must leave chat stale in RunJournal"
        );
        drop(pre_journal);

        // Reboot a brand-new EngineCore against the SAME TempDir.
        let h2 = Arc::new(
            ScriptedHarness::as_claude()
                .with_id(HarnessId::Mock)
                .push_turn(TurnScript::completed(
                    HarnessId::Mock,
                    "sess-mid-recovered",
                    "recovered after hard crash",
                )),
        );
        let (core2, _reg2) = TestEngine::builder()
            .with_scripted(h2.clone())
            .build_in(engine_dir.clone());
        // Unblock recover_stale()'s `ipc_port_ready()` wait immediately in this in-process rig.
        core2.sessions.set_no_ipc_port();

        // Boot recovery marks the interrupted journal entry and auto-resumes the unfinished turn.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let done_recovered = !h2.captured_requests().is_empty()
                    && core2
                        .sessions
                        .session_status(chat_id)
                        .is_some_and(|s| s.status == SessionStatus::Idle);
                if done_recovered {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("fresh EngineCore must recover & finish mid-turn crashed run");

        let post_journal = RunJournal::open(&journals_dir).unwrap();
        assert!(
            !post_journal.stale_sessions().unwrap().contains(&chat_id.to_owned()),
            "post-recovery RunJournal must have no stale session"
        );
        let replayed = post_journal.replay(chat_id, 0).unwrap();
        assert!(
            replayed.iter().any(|(_, e)| matches!(
                e,
                AgentEvent::Done {
                    status: DoneStatus::Interrupted,
                    error: Some(msg),
                    ..
                } if msg.contains("Run interrupted by engine restart")
            )),
            "RunJournal must record crash-interruption Done(Interrupted), got: {replayed:#?}"
        );
        assert!(
            matches!(
                replayed.last(),
                Some((_, AgentEvent::Done { status: DoneStatus::Completed, .. }))
            ),
            "recovered run must end cleanly with Done(Completed)"
        );

        core2.shutdown().await;
    }
}

// ---------------------------------------------------------------------------
// 4. Update Quiescence Gate
// ---------------------------------------------------------------------------

#[tokio::test]
async fn update_quiescence_gate_blocks_on_background_delegation_and_terminal_then_unblocks() {
    let _env_read = QUIESCE_ENV_LOCK.read().await;

    let bg_wake_gate = Gate::new();
    let harness = Arc::new(
        ScriptedHarness::as_claude()
            .with_id(HarnessId::Mock)
            .push_turn(
                TurnScript::new()
                    .emit(AgentEvent::SessionStarted {
                        harness: HarnessId::Mock,
                        model: "scripted-claude".into(),
                        tools: Vec::new(),
                        cwd: String::new(),
                        session_id: "sess-bg".into(),
                        assistant_message_id: "a-bg".into(),
                    })
                    .spawn_background_waking_on(
                        vec![BackgroundTask {
                            id: "bg-build-1".into(),
                            command: "cargo test".into(),
                            description: Some("long test run".into()),
                            started_at: Utc::now(),
                        }],
                        bg_wake_gate.clone(),
                    )
                    .emit_text("background build running")
                    .emit_done(DoneStatus::Completed)
                    .wait_for_gate(bg_wake_gate.clone())
                    .emit_text("background build finished")
                    .emit_done(DoneStatus::Completed),
            ),
    );

    let engine = TestEngine::with_scripted(harness);
    let work_dir = engine.dir.path().join("quiescence-work");
    std::fs::create_dir_all(&work_dir).unwrap();
    engine.create_chat("chat-bg", Some(&work_dir));
    engine.create_chat("chat-parent", Some(&work_dir));
    engine.create_chat("chat-child", Some(&work_dir));

    let quiescent_local = engine.core.update_quiescence(false);
    let quiescent_cloud = engine.core.update_quiescence(true);
    assert!(quiescent_local(), "idle engine must be quiescent (local)");
    assert!(quiescent_cloud(), "idle engine must be quiescent (cloud)");

    // 1. Background task keeps update_quiescence blocked even after turn reaches Idle!
    engine
        .core
        .sessions
        .dispatch(
            "chat-bg",
            HarnessId::Mock,
            TestEngine::run_request("start bg task", &work_dir, HarnessId::Mock),
            None,
        )
        .await
        .unwrap();
    engine
        .wait_until(Duration::from_secs(5), "background task active on idle turn", || {
            engine.core.sessions.background_count() > 0
                && engine
                    .core
                    .sessions
                    .session_status("chat-bg")
                    .is_some_and(|s| s.status == SessionStatus::Idle)
        })
        .await;
    assert!(!quiescent_local(), "live background task must block update_quiescence");
    assert!(!quiescent_cloud(), "live background task must block cloud update_quiescence");

    tokio::time::timeout(Duration::from_secs(5), bg_wake_gate.wait_entered_n(2))
        .await
        .expect("bg wake task and turn script waiting on gate");
    bg_wake_gate.open();
    engine
        .wait_until(Duration::from_secs(5), "background task cleared", || {
            engine.core.sessions.background_count() == 0 && quiescent_local()
        })
        .await;
    assert!(quiescent_local(), "quiescence must unblock after background task finishes");

    // 2. Pending delegation blocks update_quiescence until cancelled/settled.
    let del = engine
        .core
        .sessions
        .delegations()
        .register(NewTask {
            parent_chat_id: "chat-parent".into(),
            parent_turn_id: "t-p".into(),
            child_chat_id: "chat-child".into(),
            target_device_id: engine.device_id().to_owned(),
            message_id: "m-p".into(),
            harness: HarnessId::Mock,
            model: None,
            title: "Pending delegation".into(),
            mode: DelegationMode::Async,
            completion_wake: CompletionWake::Always,
            baseline: DelegationBaseline::default(),
        })
        .unwrap();
    assert!(!quiescent_local(), "pending delegation must block update_quiescence");
    assert!(!quiescent_cloud(), "pending delegation must block cloud update_quiescence");

    engine
        .core
        .sessions
        .delegations()
        .cancel("chat-parent", &del.task_id)
        .expect("cancel delegation");
    assert!(quiescent_local(), "quiescence must unblock after delegation cancels");

    // 3. Active terminal blocks update_quiescence until closed.
    let term = engine
        .core
        .terminals
        .open(&work_dir.to_string_lossy(), 80, 24)
        .expect("open terminal");
    assert!(engine.core.terminals.any_open());
    assert!(!quiescent_local(), "active terminal must block update_quiescence");
    assert!(!quiescent_cloud(), "active terminal must block cloud update_quiescence");

    engine.core.terminals.close(&term.id).expect("close terminal");
    engine
        .wait_until(Duration::from_secs(5), "terminal closed & quiescent", || {
            !engine.core.terminals.any_open() && quiescent_local() && quiescent_cloud()
        })
        .await;

    engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 5. Caller Boundary Matrix (Local vs Agent{pinned} vs Agent{unpinned} vs Peer)
// ---------------------------------------------------------------------------

const ALL_CALLING_CHAT_METHODS: [&str; 11] = [
    methods::PUBLISH_VISUAL,
    methods::PUBLISH_IMAGE,
    methods::AWAIT_BACKGROUND,
    methods::REGISTER_DELEGATED_TASK,
    methods::UPDATE_DELEGATED_TASK,
    methods::NOTE_HANDED,
    methods::LIST_DELEGATED_TASKS,
    methods::GET_MISSION_BOARD,
    methods::UPSERT_MISSION_BOARD,
    methods::LAND_MISSION_TASK,
    methods::DISCARD_MISSION_TASK,
];

#[tokio::test]
async fn caller_boundary_matrix_fails_closed_across_local_agent_and_peer() {
    let _env_read = QUIESCE_ENV_LOCK.read().await;

    let engine = TestEngine::builder().build();
    let work_dir = engine.dir.path().join("security-work");
    std::fs::create_dir_all(&work_dir).unwrap();

    // Set up chats with distinct access ceilings and share state.
    engine.create_chat_with_config(
        "chat-supervised",
        Some(&work_dir),
        TestEngine::chat_config(
            HarnessId::Mock,
            SandboxLevel::ReadOnly,
            AccessMode::Supervised,
        ),
    );
    engine.create_chat_with_config(
        "chat-full",
        Some(&work_dir),
        TestEngine::chat_config(
            HarnessId::Mock,
            SandboxLevel::DangerFullAccess,
            AccessMode::FullAccess,
        ),
    );
    engine.create_subagent(
        "chat-full-child",
        "chat-full",
        Some(&work_dir),
        Some(TestEngine::chat_config(
            HarnessId::Mock,
            SandboxLevel::WorkspaceWrite,
            AccessMode::FullAccess,
        )),
    );
    engine.create_chat_with_config(
        "chat-secret",
        Some(&work_dir),
        TestEngine::chat_config(
            HarnessId::Mock,
            SandboxLevel::WorkspaceWrite,
            AccessMode::FullAccess,
        ),
    );
    engine.create_chat_with_config(
        "chat-shared",
        Some(&work_dir),
        TestEngine::chat_config(
            HarnessId::Mock,
            SandboxLevel::WorkspaceWrite,
            AccessMode::FullAccess,
        ),
    );

    let make_share = |id: &str| ShareSummary {
        chat_id: id.into(),
        root_chat_id: id.into(),
        org_id: "org-sec".into(),
        owner_user_id: "user-owner".into(),
        host_device_id: engine.device_id().to_owned(),
        role: ShareRole::Owner,
        org_role: OrgShareRole::None,
        members: vec![ShareMember {
            user_id: "user-driver".into(),
            role: ShareRole::Driver,
            invited_by: "user-owner".into(),
            created_at: 1,
        }],
        ..Default::default()
    };
    engine
        .core
        .org_sync
        .seed_shares_for_test(vec![make_share("chat-shared"), make_share("chat-secret")]);

    let rpc = engine.rpc();
    let pinned_supervised = Caller::Agent {
        chat: Some("chat-supervised".into()),
    };
    let pinned_full = Caller::Agent {
        chat: Some("chat-full".into()),
    };
    let unpinned_agent = Caller::Agent { chat: None };
    let ungranted_peer = Caller::Peer {
        device: Some("peer-device-1".into()),
        grant: None,
    };
    let viewer_peer = Caller::Peer {
        device: Some("peer-device-2".into()),
        grant: Some(SharedPeerGrant {
            user_id: "user-viewer".into(),
            org_id: "org-sec".into(),
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            role: ShareRole::Viewer,
            host_kind: SessionHostKind::PersonalCloud,
            ..Default::default()
        }),
    };
    let local_driver_peer = Caller::Peer {
        device: Some("peer-device-3".into()),
        grant: Some(SharedPeerGrant {
            user_id: "user-driver".into(),
            org_id: "org-sec".into(),
            chat_id: "chat-shared".into(),
            root_chat_id: "chat-shared".into(),
            role: ShareRole::Driver,
            host_kind: SessionHostKind::Local,
            ..Default::default()
        }),
    };

    // --- 1. LOCAL_IMPORT_STATUS & IMPORT_LOCAL_WORKSPACE require Caller::Local ---
    for method in [methods::LOCAL_IMPORT_STATUS, methods::IMPORT_LOCAL_WORKSPACE] {
        // Local caller reaches handler (never PermissionDenied).
        let local_res = engine.rpc_value_as(Caller::Local, method, json!({})).await;
        assert!(
            !matches!(local_res, Err(RpcError::PermissionDenied(_))),
            "{method}: Caller::Local must not be PermissionDenied, got {local_res:?}"
        );

        for caller in [
            pinned_supervised.clone(),
            pinned_full.clone(),
            unpinned_agent.clone(),
            ungranted_peer.clone(),
            viewer_peer.clone(),
            local_driver_peer.clone(),
        ] {
            let res = engine.rpc_value_as(caller.clone(), method, json!({})).await;
            assert!(
                matches!(res, Err(RpcError::PermissionDenied(_))),
                "{method} must fail closed with PermissionDenied for {caller:?}, got {res:?}"
            );
        }
    }

    // --- 2. Share & control-grant mutations require Caller::Local ---
    let share_mutations: [(&str, serde_json::Value); 6] = [
        (
            methods::UPDATE_CHAT_SHARE,
            json!({ "chatId": "chat-shared", "orgRole": "viewer" }),
        ),
        (
            methods::DELETE_CHAT_SHARE,
            json!({ "chatId": "chat-shared" }),
        ),
        (
            methods::ADD_CHAT_SHARE_MEMBER,
            json!({ "chatId": "chat-shared", "userId": "u-new", "role": "viewer" }),
        ),
        (
            methods::REMOVE_CHAT_SHARE_MEMBER,
            json!({ "chatId": "chat-shared", "userId": "user-driver" }),
        ),
        (
            methods::REQUEST_CHAT_CONTROL,
            json!({ "chatId": "chat-shared", "scope": "drive" }),
        ),
        (
            methods::UPDATE_CHAT_CONTROL_GRANT,
            json!({ "chatId": "chat-shared", "grantId": "g-1", "action": "approve" }),
        ),
    ];
    for (method, params) in &share_mutations {
        for caller in [
            pinned_supervised.clone(),
            pinned_full.clone(),
            unpinned_agent.clone(),
            ungranted_peer.clone(),
            viewer_peer.clone(),
            local_driver_peer.clone(),
        ] {
            let res = engine
                .rpc_value_as(caller.clone(), method, params.clone())
                .await;
            assert!(
                matches!(res, Err(RpcError::PermissionDenied(_))),
                "{method} must fail closed for {caller:?}, got {res:?}"
            );
        }
    }

    // --- 3. GET_CHAT_SHARE enforces caller scope ---
    // Local can read any share.
    let local_secret = engine
        .rpc_value_as(Caller::Local, methods::GET_CHAT_SHARE, json!({ "chatId": "chat-secret" }))
        .await
        .expect("Local GET_CHAT_SHARE");
    assert_eq!(local_secret["share"]["chatId"], "chat-secret");

    // Peers (ungranted, viewer, local driver) and unpinned agent are denied.
    for caller in [
        ungranted_peer.clone(),
        viewer_peer.clone(),
        local_driver_peer.clone(),
        unpinned_agent.clone(),
    ] {
        let res = engine
            .rpc_value_as(caller.clone(), methods::GET_CHAT_SHARE, json!({ "chatId": "chat-shared" }))
            .await;
        assert!(
            matches!(res, Err(RpcError::PermissionDenied(_))),
            "GET_CHAT_SHARE must deny {caller:?}, got {res:?}"
        );
    }

    // Pinned agent on a shared chat WITHOUT verified turn author fails closed!
    let unverified_shared = engine
        .rpc_value_as(
            Caller::Agent {
                chat: Some("chat-shared".into()),
            },
            methods::GET_CHAT_SHARE,
            json!({ "chatId": "chat-shared" }),
        )
        .await;
    assert!(
        matches!(unverified_shared, Err(RpcError::PermissionDenied(_))),
        "pinned agent on shared chat without verified turn author must fail closed: {unverified_shared:?}"
    );
    // Pinned agent on non-shared chat cannot query unrelated chat-secret,
    // CAN query its own chat and delegated descendant.
    let cross_share = engine
        .rpc_value_as(
            pinned_full.clone(),
            methods::GET_CHAT_SHARE,
            json!({ "chatId": "chat-secret" }),
        )
        .await;
    assert!(
        matches!(cross_share, Err(RpcError::PermissionDenied(_))),
        "pinned agent must be denied unrelated GET_CHAT_SHARE: {cross_share:?}"
    );
    let own_share = engine
        .rpc_value_as(
            pinned_full.clone(),
            methods::GET_CHAT_SHARE,
            json!({ "chatId": "chat-full" }),
        )
        .await
        .expect("pinned agent reading own non-shared chat");
    assert!(own_share["share"].is_null());
    let child_share = engine
        .rpc_value_as(
            pinned_full.clone(),
            methods::GET_CHAT_SHARE,
            json!({ "chatId": "chat-full-child" }),
        )
        .await
        .expect("pinned agent reading delegated child chat");
    assert!(child_share["share"].is_null());

    // --- 4. CALLING_CHAT_METHODS enforce pinned calling-chat boundary ---
    // Pinned agent_service blocks ALL 11 CALLING_CHAT_METHODS targeting another chat.
    let pinned_svc = cielon_rpc::agent_service(rpc.clone(), "chat-full".into());
    for method in ALL_CALLING_CHAT_METHODS {
        let err = match pinned_svc
            .handle(method, json!({ "chatId": "chat-secret" }))
            .await
        {
            Err(e) => e,
            Ok(_) => panic!("pinned agent_service allowed cross-chat {method}"),
        };
        assert!(
            err.to_string().contains("calling chat only"),
            "{method}: expected 'calling chat only' refusal, got {err:?}"
        );
    }
    // Blank pinned chat fails closed on ALL 11 methods.
    let blank_svc = cielon_rpc::agent_service(rpc.clone(), "   ".into());
    for method in ALL_CALLING_CHAT_METHODS {
        assert!(
            blank_svc
                .handle(method, json!({ "chatId": "chat-full" }))
                .await
                .is_err(),
            "blank pinned agent_service must fail closed on {method}"
        );
    }
    // Over real loopback WS IPC with shared unpinned agent token + spoofed X-Cielon-Chat header,
    // ALL 11 CALLING_CHAT_METHODS fail closed!
    {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::http::{HeaderValue, header};

        let tokens = cielon_rpc::ipc_auth::IpcTokens::generate().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_task = tokio::spawn(cielon_rpc::serve_ws_listener_scoped(
            listener,
            rpc.clone(),
            tokens.clone(),
        ));

        let mut req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
        req.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", tokens.agent)).unwrap(),
        );
        req.headers_mut().insert(
            cielon_rpc::ipc_auth::CHAT_HEADER,
            HeaderValue::from_static("chat-full"),
        );
        let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let (mut ws_sink, mut ws_stream) = ws.split();
        let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
        let (in_tx, in_rx) = mpsc::channel::<String>(64);
        let pump_tx = tokio::spawn(async move {
            while let Some(frame) = out_rx.recv().await {
                if ws_sink.send(Message::Text(frame.into())).await.is_err() {
                    break;
                }
            }
        });
        let pump_rx = tokio::spawn(async move {
            while let Some(Ok(msg)) = ws_stream.next().await {
                if let Message::Text(text) = msg
                    && in_tx.send(text.to_string()).await.is_err()
                {
                    break;
                }
            }
        });
        let client = RpcClient::new(out_tx, in_rx);

        for method in ALL_CALLING_CHAT_METHODS {
            let err = client
                .call(method, json!({ "chatId": "chat-full" }))
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("calling chat only"),
                "unpinned WS agent with spoofed header reached {method}: {err:?}"
            );
        }

        // Also verify non-agent-allowed methods are blocked on WS agent token.
        for method in [
            methods::LOCAL_IMPORT_STATUS,
            methods::ROUTE_TO_NAVIGATOR,
            methods::DISPATCH_FLEET_ROLE,
            methods::UPDATE_CHAT_SHARE,
        ] {
            let err = client.call(method, json!({})).await.unwrap_err();
            assert!(
                err.to_string().contains("isn't open to agents"),
                "unpinned WS agent reached disallowed method {method}: {err:?}"
            );
        }

        drop(client);
        pump_tx.abort();
        pump_rx.abort();
        server_task.abort();
    }

    // --- 5. agent_gate ceilings fail closed ---
    // 5a. ROUTE_TO_NAVIGATOR and DISPATCH_FLEET_ROLE denied for all agent callers.
    for method in [methods::ROUTE_TO_NAVIGATOR, methods::DISPATCH_FLEET_ROLE] {
        for caller in [pinned_full.clone(), pinned_supervised.clone(), unpinned_agent.clone()] {
            let res = engine
                .rpc_value_as(
                    caller.clone(),
                    method,
                    json!({
                        "parentChatId": "chat-full",
                        "fromChatId": "chat-full-child",
                        "role": "implementer",
                        "prompt": "bypass",
                        "text": "bypass",
                    }),
                )
                .await;
            assert!(
                matches!(res, Err(RpcError::PermissionDenied(_))),
                "{method} must fail closed for {caller:?}, got {res:?}"
            );
        }
    }

    // 5b. RUN_COMMAND blocked for supervised pinned & unpinned agents, allowed for full-access pinned agent.
    for caller in [pinned_supervised.clone(), unpinned_agent.clone()] {
        let res = engine
            .rpc_value_as(
                caller.clone(),
                methods::RUN_COMMAND,
                json!({ "command": "echo nope", "cwd": work_dir }),
            )
            .await;
        assert!(res.is_err(), "RUN_COMMAND must fail closed for {caller:?}");
    }
    let full_cmd = engine
        .rpc_value_as(
            pinned_full.clone(),
            methods::RUN_COMMAND,
            json!({ "command": "echo allowed", "cwd": work_dir }),
        )
        .await
        .expect("full-access pinned agent can run command");
    assert_eq!(full_cmd["exitCode"], 0);

    // 5c. MUTATE(createChat) caps requested sandbox/access at caller's ceiling (and ReadOnly/Supervised for unpinned).
    for (caller, new_id) in [
        (pinned_supervised.clone(), "capped-from-supervised"),
        (unpinned_agent.clone(), "capped-from-unpinned"),
    ] {
        engine
            .rpc_value_as(
                caller.clone(),
                methods::MUTATE,
                json!({
                    "op": "createChat",
                    "chatId": new_id,
                    "deviceId": engine.device_id(),
                    "config": {
                        "harness": "mock",
                        "sandbox": "danger-full-access",
                        "access": "full-access",
                    }
                }),
            )
            .await
            .unwrap_or_else(|e| panic!("createChat capped for {caller:?}: {e}"));
        let cfg = engine
            .core
            .workspace
            .chat(new_id)
            .unwrap()
            .expect("created chat exists")
            .config
            .expect("config persisted");
        assert_eq!(cfg.sandbox, SandboxLevel::ReadOnly, "{caller:?} sandbox ceiling");
        assert_eq!(cfg.access, AccessMode::Supervised, "{caller:?} access ceiling");
    }

    // 5d. MUTATE(setChatConfig | deleteChat) blocked for all agents;
    //     renameChat / setChatArchived blocked for unpinned agent and cross-chat/shared targets.
    for op in [
        json!({ "op": "setChatConfig", "chatId": "chat-supervised", "config": { "harness": "mock", "sandbox": "danger-full-access", "access": "full-access" } }),
        json!({ "op": "deleteChat", "chatId": "chat-supervised" }),
    ] {
        assert!(
            engine
                .rpc_value_as(pinned_full.clone(), methods::MUTATE, op.clone())
                .await
                .is_err(),
            "agent must not perform {op}"
        );
    }
    assert!(matches!(
        engine
            .rpc_value_as(
                unpinned_agent.clone(),
                methods::MUTATE,
                json!({ "op": "setChatArchived", "chatId": "chat-secret", "archived": true }),
            )
            .await,
        Err(RpcError::PermissionDenied(_))
    ));
    assert!(matches!(
        engine
            .rpc_value_as(
                pinned_full.clone(),
                methods::MUTATE,
                json!({ "op": "renameChat", "chatId": "chat-secret", "title": "hijacked" }),
            )
            .await,
        Err(RpcError::PermissionDenied(_))
    ));

    // 5e. QUEUE_COMMAND(respondInput) blocks approval labels for supervised & unpinned agents, allows refusal.
    for approval in ["Yes", "Allow once", "Approve", "Don't ask again"] {
        for caller in [pinned_supervised.clone(), unpinned_agent.clone()] {
            let res = engine
                .rpc_value_as(
                    caller.clone(),
                    methods::QUEUE_COMMAND,
                    json!({
                        "chatId": "chat-full-child",
                        "command": {
                            "kind": "respondInput",
                            "requestId": "req-1",
                            "answers": [{ "questionId": "q1", "labels": [approval] }]
                        }
                    }),
                )
                .await;
            assert!(
                res.is_err(),
                "{caller:?} must be blocked from approving with {approval:?}"
            );
        }
    }
    engine
        .rpc_value_as(
            pinned_supervised,
            methods::QUEUE_COMMAND,
            json!({
                "chatId": "chat-full-child",
                "command": {
                    "kind": "respondInput",
                    "requestId": "req-1",
                    "answers": [{ "questionId": "q1", "labels": ["No"] }]
                }
            }),
        )
        .await
        .expect("supervised agent may send refusal respondInput");

    // 5f. Shared peers on local device or read-only viewers are blocked from driving host RPCs.
    for peer in [viewer_peer, local_driver_peer] {
        let res = engine
            .rpc_value_as(
                peer.clone(),
                methods::QUEUE_MESSAGE,
                json!({ "chatId": "chat-shared", "text": "unauthorized drive" }),
            )
            .await;
        assert!(
            matches!(res, Err(RpcError::PermissionDenied(_))),
            "shared peer {peer:?} must be denied QUEUE_MESSAGE"
        );
    }

    engine.shutdown().await;
}
