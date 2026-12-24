#![allow(dead_code)]

pub mod voice_relay;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use cielon_doc::{MessagePart, MessageRole, MessageStatus};
use cielon_engine::{EngineCore, EngineProfile, EngineRpc, HarnessRegistry};
use cielon_harness::Harness;
use cielon_harness::scripted::ScriptedHarness;
use cielon_proto::{
    AccessMode, ChatConfig, ChatKind, ChildKind, HarnessId, NavigatorConfig, RunRequest,
    SandboxLevel, SessionStatus,
};
use cielon_rpc::{Caller, RpcError, RpcReply, RpcService};
use serde_json::Value;

pub struct TestEngineBuilder {
    harnesses: Vec<Arc<dyn Harness>>,
    default_harness: Option<HarnessId>,
    device_id: Option<String>,
    use_local_profile: bool,
}

impl Default for TestEngineBuilder {
    fn default() -> Self {
        Self {
            harnesses: Vec::new(),
            default_harness: None,
            device_id: None,
            use_local_profile: true,
        }
    }
}

impl TestEngineBuilder {
    pub fn with_scripted(mut self, harness: Arc<ScriptedHarness>) -> Self {
        if self.default_harness.is_none() {
            self.default_harness = Some(harness.id());
        }
        self.harnesses.push(harness);
        self
    }

    pub fn with_harness(mut self, harness: Arc<dyn Harness>) -> Self {
        if self.default_harness.is_none() {
            self.default_harness = Some(harness.id());
        }
        self.harnesses.push(harness);
        self
    }

    pub fn default_harness(mut self, id: HarnessId) -> Self {
        self.default_harness = Some(id);
        self
    }

    pub fn device_id(mut self, device_id: impl Into<String>) -> Self {
        self.device_id = Some(device_id.into());
        self
    }

    pub fn raw_dir(mut self) -> Self {
        self.use_local_profile = false;
        self
    }

    pub fn build_in(self, engine_dir: PathBuf) -> (EngineCore, Arc<HarnessRegistry>) {
        std::fs::create_dir_all(&engine_dir).expect("create engine dir");

        let registry = Arc::new(HarnessRegistry::new());
        let mut default_harness = self.default_harness;
        if self.harnesses.is_empty() {
            let mock = Arc::new(ScriptedHarness::as_mock());
            default_harness.get_or_insert(mock.id());
            registry.register(mock);
        } else {
            for h in self.harnesses {
                registry.register(h);
            }
        }
        let default_harness = default_harness.unwrap_or(HarnessId::Mock);

        let core = if self.use_local_profile {
            let profile = EngineProfile::local(&engine_dir).expect("local profile");
            if let Some(dev_id) = self.device_id {
                std::fs::create_dir_all(profile.store_root()).expect("create profile root");
                std::fs::write(profile.store_root().join("device-id"), dev_id)
                    .expect("write device-id");
            }
            EngineCore::assemble_with_profile(profile, registry.clone(), default_harness, None)
                .expect("assemble TestEngine")
        } else {
            if let Some(dev_id) = self.device_id {
                std::fs::write(engine_dir.join("device-id"), dev_id).expect("write device-id");
            }
            EngineCore::assemble(&engine_dir, registry.clone(), default_harness, None)
                .expect("assemble TestEngine")
        };

        (core, registry)
    }

    pub fn build(self) -> TestEngine {
        let dir = tempfile::tempdir().expect("create test engine tempdir");
        let engine_dir = dir.path().join("engine");
        let use_local_profile = self.use_local_profile;
        let (core, registry) = self.build_in(engine_dir.clone());

        TestEngine {
            dir,
            engine_dir,
            use_local_profile,
            core,
            registry,
        }
    }
}

pub struct TestEngine {
    pub dir: tempfile::TempDir,
    pub engine_dir: PathBuf,
    pub use_local_profile: bool,
    pub core: EngineCore,
    pub registry: Arc<HarnessRegistry>,
}

impl TestEngine {
    pub fn builder() -> TestEngineBuilder {
        TestEngineBuilder::default()
    }

    pub fn with_scripted(harness: Arc<ScriptedHarness>) -> Self {
        Self::builder().with_scripted(harness).build()
    }

    pub fn rpc(&self) -> Arc<EngineRpc> {
        self.core.rpc_service()
    }

    pub fn device_id(&self) -> &str {
        &self.core.device_id
    }

    pub fn data_dir(&self) -> &Path {
        &self.engine_dir
    }

    pub fn store_root(&self) -> PathBuf {
        if self.use_local_profile {
            EngineProfile::local(&self.engine_dir)
                .expect("local profile")
                .store_root()
                .to_path_buf()
        } else {
            self.engine_dir.join("orgs/dev-org/dev-user")
        }
    }

    pub fn create_chat(&self, chat_id: &str, cwd: Option<&Path>) {
        self.core
            .workspace
            .create_chat(
                chat_id,
                None,
                Some(&self.core.device_id),
                None,
                cwd.map(|p| p.to_string_lossy().into_owned()),
            )
            .expect("create_chat");
    }

    pub fn create_chat_with_config(
        &self,
        chat_id: &str,
        cwd: Option<&Path>,
        config: ChatConfig,
    ) {
        self.core
            .workspace
            .create_chat_hosted(
                chat_id,
                None,
                Some(&self.core.device_id),
                None,
                Some(config),
                cwd.map(|p| p.to_string_lossy().into_owned()),
                None,
                None,
            )
            .expect("create_chat_with_config");
    }

    pub fn create_subagent(
        &self,
        chat_id: &str,
        parent_chat_id: &str,
        cwd: Option<&Path>,
        config: Option<ChatConfig>,
    ) {
        self.core
            .workspace
            .create_chat_hosted(
                chat_id,
                None,
                Some(&self.core.device_id),
                None,
                config,
                cwd.map(|p| p.to_string_lossy().into_owned()),
                Some(parent_chat_id.to_owned()),
                Some(ChildKind::Subagent),
            )
            .expect("create_subagent");
    }

    pub fn chat_config(
        harness: HarnessId,
        sandbox: SandboxLevel,
        access: AccessMode,
    ) -> ChatConfig {
        ChatConfig {
            harness,
            model: None,
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox,
            access,
            plan: false,
        }
    }

    pub fn create_navigator(
        &self,
        chat_id: &str,
        cwd: &Path,
        harness: HarnessId,
        nav: Option<NavigatorConfig>,
    ) {
        let cfg = ChatConfig {
            harness,
            model: None,
            reasoning: None,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: AccessMode::AutoAcceptEdits,
            plan: false,
        };
        self.core
            .workspace
            .create_chat_hosted_with_kind(
                chat_id,
                None,
                Some(&self.core.device_id),
                None,
                Some(cfg),
                Some(cwd.to_string_lossy().into_owned()),
                None,
                None,
                ChatKind::Navigator,
                Some(nav.unwrap_or_default()),
            )
            .expect("create_navigator");
    }

    pub fn run_request(prompt: &str, cwd: &Path, harness: HarnessId) -> RunRequest {
        RunRequest {
            mcp: None,
            prompt: prompt.into(),
            harness: Some(harness),
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: cwd.to_string_lossy().into_owned(),
            sandbox: SandboxLevel::WorkspaceWrite,
            auto_approve: false,
            access: AccessMode::FullAccess,
            plan: false,
            code_mode: false,
            zeron_mcp_only: false,
            attachments: Vec::new(),
            worktree: None,
            resume: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
        }
    }

    pub async fn wait_status(&self, chat_id: &str, expected: SessionStatus, timeout: Duration) {
        tokio::time::timeout(timeout, async {
            loop {
                if self
                    .core
                    .sessions
                    .session_status(chat_id)
                    .is_some_and(|s| s.status == expected)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {chat_id} to reach {expected:?}"));
    }

    pub async fn wait_until<F>(&self, timeout: Duration, what: &str, mut predicate: F)
    where
        F: FnMut() -> bool,
    {
        tokio::time::timeout(timeout, async {
            loop {
                if predicate() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    pub fn assistant_texts(&self, chat_id: &str) -> Vec<(String, Option<MessageStatus>)> {
        self.core
            .doc_host
            .open(chat_id)
            .ok()
            .and_then(|h| h.doc().read_entries().ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.role == MessageRole::Assistant)
            .map(|e| {
                let text = e
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        MessagePart::Text { text, .. } => Some(text.as_str()),
                        MessagePart::Error { message, .. } => Some(message.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                (text, e.status)
            })
            .collect()
    }

    pub async fn rpc_value(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let rpc = self.rpc();
        match rpc.handle(method, params).await? {
            RpcReply::Value(v) => Ok(v),
            RpcReply::Stream(_) => panic!("expected Value reply for {method}, got Stream"),
        }
    }

    pub async fn rpc_value_as(
        &self,
        caller: Caller,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let rpc = self.rpc();
        match cielon_rpc::with_caller(caller, rpc.handle(method, params)).await? {
            RpcReply::Value(v) => Ok(v),
            RpcReply::Stream(_) => panic!("expected Value reply for {method}, got Stream"),
        }
    }

    pub async fn shutdown(self) {
        self.core.shutdown().await;
    }
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// Runs an isolated git command in `dir` with deterministic author/committer
/// identity and zero ambient config/hooks/network prompts.
pub fn git_cmd(dir: &Path, args: &[&str]) -> String {
    let null = null_device();
    let hooks = format!("core.hooksPath={null}");
    let out = Command::new("git")
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_AUTHOR_NAME", "Cielon Test")
        .env("GIT_AUTHOR_EMAIL", "test@cielon.local")
        .env("GIT_COMMITTER_NAME", "Cielon Test")
        .env("GIT_COMMITTER_EMAIL", "test@cielon.local")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .args([
            "-c",
            "user.name=Cielon Test",
            "-c",
            "user.email=test@cielon.local",
            "-c",
            "commit.gpgsign=false",
            "-c",
            &hooks,
        ])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} in {} failed:\nstdout: {}\nstderr: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8(out.stdout)
        .expect("utf8 git output")
        .trim()
        .to_owned()
}

/// Runs an isolated git command and returns whether it exited successfully.
pub fn git_ok(dir: &Path, args: &[&str]) -> bool {
    let null = null_device();
    let hooks = format!("core.hooksPath={null}");
    Command::new("git")
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_AUTHOR_NAME", "Cielon Test")
        .env("GIT_AUTHOR_EMAIL", "test@cielon.local")
        .env("GIT_COMMITTER_NAME", "Cielon Test")
        .env("GIT_COMMITTER_EMAIL", "test@cielon.local")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null)
        .args([
            "-c",
            "user.name=Cielon Test",
            "-c",
            "user.email=test@cielon.local",
            "-c",
            "commit.gpgsign=false",
            "-c",
            &hooks,
        ])
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Initializes a fresh git repo on branch `main` with an initial commit.
pub fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).expect("create repo dir");
    git_cmd(dir, &["init", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "# Test Repo\n").expect("write README");
    std::fs::write(dir.join("shared.txt"), "base-line\n").expect("write shared.txt");
    git_cmd(dir, &["add", "."]);
    git_cmd(dir, &["commit", "-m", "initial commit"]);
}
