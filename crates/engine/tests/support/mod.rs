#![allow(dead_code)]

pub mod voice_relay;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use cielon_engine::{EngineCore, EngineProfile, EngineRpc, HarnessRegistry};
use cielon_harness::Harness;
use cielon_harness::scripted::ScriptedHarness;
use cielon_proto::{
    AccessMode, ChatConfig, ChatKind, HarnessId, NavigatorConfig, RunRequest, SandboxLevel,
    SessionStatus,
};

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

    pub fn build(self) -> TestEngine {
        let dir = tempfile::tempdir().expect("create test engine tempdir");
        let engine_dir = dir.path().join("engine");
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

        TestEngine {
            dir,
            engine_dir,
            core,
            registry,
        }
    }
}

pub struct TestEngine {
    pub dir: tempfile::TempDir,
    pub engine_dir: PathBuf,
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

    pub async fn shutdown(self) {
        self.core.shutdown().await;
    }
}
