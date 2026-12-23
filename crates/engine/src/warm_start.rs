use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use tokio::sync::watch;
use cielon_proto::{HarnessId, RunRequest};

use super::{Inner, SessionsEngine, lock};
use crate::EngineError;

pub(crate) const OPEN_LEASE: Duration = Duration::from_secs(60);

fn lease(inner: &Inner, typed: bool) -> Duration {
    if let Some((open, on_typed)) = *lock(&inner.warm_leases) {
        return if typed { on_typed } else { open };
    }
    let ms = |key: &str| {
        std::env::var(key)
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_millis)
    };
    if typed {
        ms("CIELON_WARM_TYPED_MS")
            .or_else(|| ms("ZERON_WARM_TYPED_MS"))
            .unwrap_or(super::AGENT_IDLE_STOP)
    } else {
        ms("CIELON_WARM_OPEN_MS")
            .or_else(|| ms("ZERON_WARM_OPEN_MS"))
            .unwrap_or(OPEN_LEASE)
    }
}

const MAX_WARM: usize = 4;

const LAUNCH_WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Launch {
    Launching,
    Ready,
    Failed,
}

pub(super) struct WarmStart {
    harness: HarnessId,
    asked: RunRequest,
    key: String,
    generation: u64,
    launch: watch::Receiver<Launch>,
    parked: Option<Parked>,
    renewed: Instant,
    lease: Duration,
}

pub(super) struct Parked {
    pub(super) tools_mode: super::ZeronToolsMode,
    pub(super) mcp: Option<cielon_proto::McpServer>,
    pub(super) grant: Option<cielon_mcp::http::Grant>,
    pub(super) extra_mcp: Vec<cielon_proto::McpServer>,
    pub(super) extra_grants: Vec<cielon_mcp::http::Grant>,
    pub(super) system_instructions: Option<String>,
    pub(super) disable_native_subagents: bool,
    pub(super) execution_lease: Arc<tokio::sync::OwnedRwLockReadGuard<()>>,
    pub(super) credential: Option<String>,
    pub(super) binary: Option<String>,
    pub(super) side_chats_only: bool,
    pub(super) code_mode: bool,
    pub(super) zeron_mcp_only: bool,
    pub(super) delegation: cielon_mcp::Delegation,
    pub(super) extra_mcp_key: [u8; 32],
    pub(super) run_file: Option<std::path::PathBuf>,
    made_folder: Option<std::path::PathBuf>,
}

pub(super) struct Taken {
    pub(super) key: String,
    pub(super) parked: Parked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WarmOutcome {
    Started,
    Renewed,
    Unsupported,
}

fn same_ask(a: &RunRequest, b: &RunRequest) -> bool {
    a.harness == b.harness
        && a.model == b.model
        && a.reasoning == b.reasoning
        && a.model_options == b.model_options
        && a.cwd == b.cwd
        && a.sandbox == b.sandbox
        && a.access == b.access
        && a.plan == b.plan
        && a.resume == b.resume
        && a.code_mode == b.code_mode
        && a.zeron_mcp_only == b.zeron_mcp_only
        && a.auto_approve == b.auto_approve
}

/// Build a pre-warm [`RunRequest`] for an existing idle Cloud chat from its
/// saved workspace record so the harness CLI (e.g. Claude Code or Codex
/// app-server) can initialize while the machine finishes waking or while the
/// user is still composing their next prompt.
pub fn cloud_prewarm_request(
    chat: &cielon_proto::Chat,
    fallback_cwd: Option<&str>,
) -> Option<(HarnessId, RunRequest)> {
    if chat.archived {
        return None;
    }
    let config = chat.config.as_ref()?;
    let cwd = chat
        .harness_session_cwd
        .as_deref()
        .or(chat.cwd.as_deref())
        .or(fallback_cwd)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let resume = chat
        .harness_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|_| {
            chat.harness_session_harness
                .as_deref()
                .is_none_or(|h| HarnessId::from_slug(h) == Some(config.harness))
        })
        .map(str::to_owned);
    let request = RunRequest {
        prompt: String::new(),
        harness: Some(config.harness),
        model: config.model.clone(),
        reasoning: config.reasoning,
        model_options: config.model_options.clone(),
        cwd,
        sandbox: config.sandbox,
        auto_approve: false,
        access: config.access,
        plan: config.plan,
        code_mode: false,
        zeron_mcp_only: false,
        resume,
        attachments: Vec::new(),
        worktree: None,
        mcp: None,
        extra_mcp: Vec::new(),
        env: std::collections::BTreeMap::new(),
        system_instructions: None,
        disable_native_subagents: false,
    };
    Some((config.harness, request))
}

fn next_generation() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl SessionsEngine {
    pub async fn warm_start(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        request: RunRequest,
        typed: bool,
    ) -> Result<WarmOutcome, EngineError> {
        self.warm_start_inner(chat_id, harness_id, request, typed, false)
            .await
    }

    /// Pre-warm a known, currently idle Cloud chat (preserving its `resume`
    /// provider session ID) right after boot/checkout or VM resume so the
    /// agent CLI is hot by the time the next message arrives.
    pub async fn warm_start_cloud_chat(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        request: RunRequest,
    ) -> Result<WarmOutcome, EngineError> {
        self.warm_start_inner(chat_id, harness_id, request, false, true)
            .await
    }

    async fn warm_start_inner(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        mut request: RunRequest,
        typed: bool,
        allow_known_cloud: bool,
    ) -> Result<WarmOutcome, EngineError> {
        if chat_id.trim().is_empty() {
            return Err(EngineError::Other(
                "a warm start needs the chat's id".into(),
            ));
        }
        if std::env::var("CIELON_WARM_START")
            .or_else(|_| std::env::var("ZERON_WARM_START"))
            .is_ok_and(|v| v == "0")
            || self
                .inner
                .shutting_down
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(WarmOutcome::Unsupported);
        }
        let blocked = if allow_known_cloud {
            lock(&self.inner.runs).contains_key(chat_id)
                || self
                    .inner
                    .workspace()
                    .is_some_and(|ws| ws.chat_deleted(chat_id))
                || request.worktree.is_some()
        } else {
            self.inner.chat_known(chat_id) || request.worktree.is_some()
        };
        if blocked {
            self.warm_stop(chat_id).await;
            return Ok(WarmOutcome::Unsupported);
        }
        let harness = self.inner.registry.resolve(harness_id)?;
        if !harness.prewarms() || self.inner.registry.update_pending(harness_id) {
            self.warm_stop(chat_id).await;
            return Ok(WarmOutcome::Unsupported);
        }
        request.harness = Some(harness_id);
        request.code_mode = self.inner.registry.code_mode(harness_id);
        request.zeron_mcp_only = self.inner.zeron_mcp_only(harness_id);
        request.prompt.clear();
        request.attachments.clear();
        request.mcp = None;
        request.extra_mcp.clear();
        request.env.clear();
        if !allow_known_cloud {
            request.resume = None;
        }
        if cielon_proto::projectless::is_home_cwd(&request.cwd) {
            request.cwd = cielon_proto::projectless::scratch_cwd(chat_id, chrono::Utc::now());
        }
        {
            let mut warm = lock(&self.inner.warm);
            if let Some(w) = warm.get_mut(chat_id)
                && w.harness == harness_id
                && same_ask(&w.asked, &request)
                && *w.launch.borrow() != Launch::Failed
            {
                w.renewed = Instant::now();
                w.lease = w.lease.max(lease(&self.inner, typed));
                return Ok(WarmOutcome::Renewed);
            }
        }
        if let Some(old) = lock(&self.inner.warm).remove(chat_id) {
            let inner = self.inner.clone();
            let chat = chat_id.to_owned();
            tokio::spawn(async move { end_warm(&inner, &chat, old).await });
        }
        let generation = next_generation();
        let key = format!("{chat_id}#{generation}");
        let (launched, launch) = watch::channel(Launch::Launching);
        {
            let mut warm = lock(&self.inner.warm);
            if warm.len() >= MAX_WARM {
                return Ok(WarmOutcome::Unsupported);
            }
            warm.insert(
                chat_id.to_owned(),
                WarmStart {
                    harness: harness_id,
                    asked: request.clone(),
                    key: key.clone(),
                    generation,
                    launch,
                    parked: None,
                    renewed: Instant::now(),
                    lease: lease(&self.inner, typed),
                },
            );
        }
        if lock(&self.inner.runs).contains_key(chat_id) {
            take_generation(&self.inner, chat_id, generation);
            let _ = launched.send(Launch::Failed);
            return Ok(WarmOutcome::Unsupported);
        }
        self.watch_lease(chat_id.to_owned(), generation);
        let engine = self.clone();
        let chat = chat_id.to_owned();
        let launch = tokio::spawn(async move {
            let outcome = engine
                .launch_warm(&chat, harness_id, &key, generation, request)
                .await;
            let state = match &outcome {
                Ok(true) => Launch::Ready,
                Ok(false) => Launch::Failed,
                Err(message) => {
                    tracing::info!(chat = %chat, %message, "warm start failed");
                    if let Some(warm) = take_generation(&engine.inner, &chat, generation) {
                        end_warm(&engine.inner, &chat, warm).await;
                    }
                    Launch::Failed
                }
            };
            let _ = launched.send(state);
            state
        });
        match launch.await {
            Ok(Launch::Ready) => {
                tracing::info!(chat = %chat_id, harness = ?harness_id, "warm start");
                Ok(WarmOutcome::Started)
            }
            _ => Ok(WarmOutcome::Unsupported),
        }
    }

    async fn launch_warm(
        &self,
        chat_id: &str,
        harness_id: HarnessId,
        key: &str,
        generation: u64,
        mut request: RunRequest,
    ) -> Result<bool, String> {
        let harness = self
            .inner
            .registry
            .resolve(harness_id)
            .map_err(|e| e.to_string())?;
        let execution_lease = tokio::time::timeout(
            Duration::from_secs(2),
            self.inner.registry.execution_lease(harness_id),
        )
        .await
        .map_err(|_| "its CLI is being updated".to_owned())?;
        let scratch_root = self.scratch_root();
        let made_folder = cielon_proto::projectless::is_scratch_cwd(&request.cwd)
            .then(|| {
                let name = request.cwd.trim().rsplit('/').next().unwrap_or_default();
                scratch_root.join(name)
            })
            .filter(|folder| !folder.exists());
        let launched = async {
            request.cwd = crate::repos::resolve_chat_cwd(&request.cwd, &scratch_root)?;
            let side_chats_only = self.inner.side_chats_only(chat_id, harness_id);
            let delegation = self.inner.delegation(chat_id);
            self.inner.refresh_mcp_servers_for_run().await;
            let setup = self.inner.build_zeron_tools(
                chat_id,
                harness_id,
                &request,
                side_chats_only,
                harness.wakes_on_background(),
            );
            let tools_mode = setup.mode;
            let mcp = setup.mcp;
            let grant = setup.grant;
            let run_file = setup.run_file;
            let include_managed_external_mcp = setup.include_managed_external_mcp;
            let system_instructions = setup.system_instructions;
            let disable_native_subagents = setup.disable_native_subagents;
            request.mcp = mcp.clone();
            request.system_instructions = system_instructions.clone();
            request.disable_native_subagents = disable_native_subagents;
            let extra_origin = grant
                .as_ref()
                .map(|g| g.origin().clone())
                .unwrap_or_else(|| cielon_mcp::Origin {
                    chat_id: Some(chat_id.to_owned()),
                    device_id: Some(self.inner.device_id.clone()),
                    access: request.effective_access(),
                    cwd: Some(request.cwd.clone()),
                    ..Default::default()
                });
            let (extra_mcp, extra_grants) = self
                .inner
                .extra_mcp_servers(Some(&extra_origin), include_managed_external_mcp);
            request.extra_mcp = extra_mcp.clone();
            let extra_mcp_key = super::extra_mcp_digest(&request.extra_mcp);
            let origin = cielon_proto::chat_origin(chat_id);
            request
                .env
                .insert(cielon_proto::ORIGIN_ENV.into(), origin.clone());
            request
                .env
                .insert(cielon_proto::LEGACY_ORIGIN_ENV.into(), origin);
            if let Some(path) = run_file.as_ref() {
                let run_file_val = path.to_string_lossy().into_owned();
                request.env.insert(
                    cielon_proto::McpServer::RUN_FILE_ENV.into(),
                    run_file_val.clone(),
                );
                request.env.insert(
                    cielon_proto::McpServer::LEGACY_RUN_FILE_ENV.into(),
                    run_file_val,
                );
            }
            self.inner
                .registry
                .prepare_run(harness_id, Some(chat_id), &mut request)
                .await
                .map_err(|message| format!("not prepared: {message}"))?;
            let credential = self
                .inner
                .registry
                .run_credential(harness_id, Some(chat_id))
                .await;
            let binary = {
                let harness = harness.clone();
                tokio::task::spawn_blocking(move || super::binary_identity(harness.as_ref()))
                    .await
                    .ok()
                    .flatten()
            };
            if !self.is_current(chat_id, generation) {
                return Ok(None);
            }
            let code_mode = request.code_mode;
            let zeron_mcp_only = request.zeron_mcp_only;
            harness
                .prewarm(key, request)
                .await
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(Some(Parked {
                tools_mode,
                mcp,
                grant,
                extra_mcp,
                extra_grants,
                system_instructions,
                disable_native_subagents,
                execution_lease: Arc::new(execution_lease),
                credential,
                binary,
                side_chats_only,
                code_mode,
                zeron_mcp_only,
                delegation,
                extra_mcp_key,
                run_file,
                made_folder: made_folder.clone(),
            }))
        };
        let parked = match launched.await {
            Ok(Some(parked)) => parked,
            Ok(None) => {
                remove_if_empty(made_folder.as_deref());
                return Ok(false);
            }
            Err(message) => {
                remove_if_empty(made_folder.as_deref());
                return Err(message);
            }
        };
        let unclaimed = {
            let mut warm = lock(&self.inner.warm);
            match warm.get_mut(chat_id).filter(|w| w.generation == generation) {
                Some(w) => {
                    w.parked = Some(parked);
                    None
                }
                None => Some(parked),
            }
        };
        match unclaimed {
            None => Ok(true),
            Some(parked) => {
                harness.discard_warm(key).await;
                remove_if_empty(parked.made_folder.as_deref());
                Ok(false)
            }
        }
    }

    fn is_current(&self, chat_id: &str, generation: u64) -> bool {
        lock(&self.inner.warm)
            .get(chat_id)
            .is_some_and(|w| w.generation == generation)
    }

    pub async fn warm_stop(&self, chat_id: &str) {
        self.inner.stop_warm(chat_id).await;
    }

    pub async fn warm_stop_all(&self) {
        let all: Vec<(String, WarmStart)> = lock(&self.inner.warm).drain().collect();
        futures::future::join_all(
            all.into_iter()
                .map(|(chat_id, warm)| async move { end_warm(&self.inner, &chat_id, warm).await }),
        )
        .await;
    }

    pub fn set_warm_leases(&self, open: Duration, typed: Duration) {
        *lock(&self.inner.warm_leases) = Some((open, typed));
    }

    pub fn warm_chats(&self) -> Vec<String> {
        lock(&self.inner.warm).keys().cloned().collect()
    }

    fn scratch_root(&self) -> std::path::PathBuf {
        self.inner
            .scratch_root
            .get()
            .cloned()
            .unwrap_or_else(|| crate::repos::home_dir().join(".cielon-app").join("scratch"))
    }

    fn watch_lease(&self, chat_id: String, generation: u64) {
        let inner = Arc::downgrade(&self.inner);
        tokio::spawn(async move {
            let mut wait = Duration::ZERO;
            loop {
                tokio::time::sleep(wait).await;
                let Some(inner) = inner.upgrade() else { return };
                let (renewed, lease) = match lock(&inner.warm).get(&chat_id) {
                    Some(warm) if warm.generation == generation => (warm.renewed, warm.lease),
                    _ => return,
                };
                let left = lease.saturating_sub(renewed.elapsed());
                if !left.is_zero() {
                    wait = left;
                    continue;
                }
                if let Some(warm) = take_generation(&inner, &chat_id, generation) {
                    tracing::info!(chat = %chat_id, "warm start stopped: its lease ran out");
                    end_warm(&inner, &chat_id, warm).await;
                }
                return;
            }
        });
    }
}

impl Inner {
    fn chat_known(&self, chat_id: &str) -> bool {
        lock(&self.runs).contains_key(chat_id)
            || self
                .workspace()
                .is_some_and(|ws| ws.chat_deleted(chat_id) || !matches!(ws.chat(chat_id), Ok(None)))
    }

    pub(super) async fn take_warm(&self, chat_id: &str, harness_id: HarnessId) -> Option<Taken> {
        let (generation, mut launch) = {
            let warm = lock(&self.warm);
            let w = warm.get(chat_id)?;
            (w.generation, w.launch.clone())
        };
        let _ = tokio::time::timeout(
            LAUNCH_WAIT,
            launch.wait_for(|launch| *launch != Launch::Launching),
        )
        .await;
        let mut warm = take_generation(self, chat_id, generation)?;
        if warm.harness != harness_id || warm.parked.is_none() {
            tracing::info!(chat = %chat_id, "warm start not used: not parked, or another agent");
            end_warm(self, chat_id, warm).await;
            return None;
        }
        let mut parked = warm.parked.take()?;
        parked.made_folder = None;
        Some(Taken {
            key: std::mem::take(&mut warm.key),
            parked,
        })
    }

    pub(super) async fn stop_warm(&self, chat_id: &str) {
        let Some(warm) = lock(&self.warm).remove(chat_id) else {
            return;
        };
        end_warm(self, chat_id, warm).await;
    }

    pub(super) async fn discard_taken(
        &self,
        harness: &dyn cielon_harness::Harness,
        chat_id: &str,
        taken: Taken,
        why: &str,
    ) {
        tracing::info!(chat = %chat_id, why, "warm start not used");
        harness.discard_warm(&taken.key).await;
        drop(taken);
    }
}

fn take_generation(inner: &Inner, chat_id: &str, generation: u64) -> Option<WarmStart> {
    let mut warm = lock(&inner.warm);
    if warm
        .get(chat_id)
        .is_some_and(|w| w.generation == generation)
    {
        warm.remove(chat_id)
    } else {
        None
    }
}

async fn end_warm(inner: &Inner, chat_id: &str, warm: WarmStart) {
    if let Some(parked) = &warm.parked {
        if let Ok(harness) = inner.registry.resolve(warm.harness) {
            harness.discard_warm(&warm.key).await;
        }
        remove_if_empty(parked.made_folder.as_deref());
    }
    tracing::info!(chat = %chat_id, "warm start stopped");
    drop(warm);
}

fn remove_if_empty(folder: Option<&std::path::Path>) {
    if let Some(folder) = folder {
        let _ = std::fs::remove_dir(folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cielon_proto::{AccessMode, Chat, ChatConfig, SandboxLevel};

    fn sample_chat() -> Chat {
        Chat {
            id: "chat-cloud-1".into(),
            device_id: "cloud-dev-1".into(),
            title: None,
            archived: false,
            cwd: Some("/home/user/repo".into()),
            branch: Some("main".into()),
            checkout_id: None,
            source_context: None,
            config: Some(ChatConfig {
                harness: HarnessId::ClaudeCode,
                model: Some("claude-sonnet-4-6".into()),
                reasoning: None,
                unrecognized_reasoning: None,
                model_options: Default::default(),
                sandbox: SandboxLevel::WorkspaceWrite,
                unrecognized_sandbox: None,
                access: AccessMode::default(),
                plan: false,
            }),
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::Utc::now(),
            harness_session_id: Some("sess-abc".into()),
            harness_session_cwd: None,
            harness_session_harness: Some(HarnessId::ClaudeCode.as_str().into()),
            space_id: None,
            last_seen_at: None,
            room_gen: None,
            parent_chat_id: None,
            child_kind: None,
            sleep: None,
            api_usage: None,
            kind: Default::default(),
            navigator: None,
        }
    }

    #[test]
    fn cloud_prewarm_request_carries_matching_resume_and_skips_mismatched_or_archived() {
        let chat = sample_chat();
        let (harness, req) = cloud_prewarm_request(&chat, Some("/fallback")).unwrap();
        assert_eq!(harness, HarnessId::ClaudeCode);
        assert_eq!(req.cwd, "/home/user/repo");
        assert_eq!(req.resume.as_deref(), Some("sess-abc"));
        assert_eq!(req.model.as_deref(), Some("claude-sonnet-4-6"));

        let mut switched = sample_chat();
        switched.harness_session_harness = Some("codex".into());
        let (_, req_switched) = cloud_prewarm_request(&switched, None).unwrap();
        assert_eq!(req_switched.resume, None);

        let mut archived = sample_chat();
        archived.archived = true;
        assert!(cloud_prewarm_request(&archived, None).is_none());
    }
}
