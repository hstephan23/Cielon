use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use cielon_proto::WorkspaceScope;
use cielon_update::transaction;
use tokio_util::sync::CancellationToken;

use crate::{EngineConfig, EngineCore, InstanceLock};

const HANDOFF: Duration = Duration::from_secs(60);
const EDGE_PROOF: Duration = Duration::from_secs(3 * 60);
const SETTLE: Duration = Duration::from_secs(5);
const TIDY_AFTER: Duration = Duration::from_secs(2);
const TRIAL_FAILED_EXIT: i32 = 75;

#[derive(Default)]
struct CommitCoordinator {
    state: Mutex<CommitState>,
}

#[derive(Default)]
struct CommitState {
    claimed: HashSet<String>,
    profileless_cancel: Option<CancellationToken>,
}

impl CommitCoordinator {
    fn register_profileless(&self) -> CancellationToken {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = state.profileless_cancel.take() {
            prev.cancel();
        }
        let token = CancellationToken::new();
        state.profileless_cancel = Some(token.clone());
        token
    }

    fn cancel_profileless(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(token) = state.profileless_cancel.take() {
            token.cancel();
        }
    }

    fn try_claim(&self, trial_id: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .claimed
            .insert(trial_id.to_owned())
    }
}

fn coordinator() -> &'static CommitCoordinator {
    static COORD: OnceLock<CommitCoordinator> = OnceLock::new();
    COORD.get_or_init(CommitCoordinator::default)
}

pub(crate) fn boot(data_dir: &Path) -> anyhow::Result<()> {
    transaction::boot_with_all_locks(data_dir, &transaction::BootOptions::for_this_process(), || {
        acquire_all_locks(data_dir, HANDOFF)
    })
}

fn acquire_all_locks(data_dir: &Path, timeout: Duration) -> anyhow::Result<Vec<InstanceLock>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match try_acquire_all_locks(data_dir) {
            Ok(locks) => return Ok(locks),
            Err(err) if std::time::Instant::now() >= deadline => return Err(err.into()),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

fn try_acquire_all_locks(data_dir: &Path) -> Result<Vec<InstanceLock>, crate::EngineError> {
    let mut locked_dirs = vec![data_dir.to_path_buf()];
    let mut locks = vec![InstanceLock::acquire(data_dir)?];
    loop {
        let mut added = false;
        for dir in transaction::profile_lock_dirs(data_dir) {
            if !locked_dirs.contains(&dir) {
                locks.push(InstanceLock::acquire(&dir)?);
                locked_dirs.push(dir);
                added = true;
            }
        }
        if !added {
            return Ok(locks);
        }
    }
}

pub(crate) fn refuse_mid_update(data_dir: &Path) -> Result<(), crate::EngineError> {
    use transaction::Phase;
    let mid_update = transaction::read(data_dir)
        .is_some_and(|update| matches!(update.phase, Phase::Trial | Phase::Restoring));
    if mid_update && !transaction::in_trial() {
        return Err(crate::EngineError::Other(
            "Cielon is finishing an update. Try again in a moment.".into(),
        ));
    }
    Ok(())
}

fn fail(data_dir: &Path, why: &str) -> ! {
    tracing::error!(%why, "update trial failed");
    transaction::note_trial_failure(data_dir, why);
    std::process::exit(TRIAL_FAILED_EXIT)
}

async fn answers_on_its_port(port: u16, token_dir: &Path, data_dir: &Path) -> Result<(), String> {
    let token_file = cielon_rpc::ipc_auth::token_path(token_dir);
    let client = cielon_rpc::connect_ipc_with_token_file(port, Some(&token_file), Some(data_dir))
        .await
        .map_err(|err| format!("it isn't answering on its port ({err})"))?;
    for method in [cielon_rpc::methods::ENGINE_INFO, cielon_rpc::methods::ENGINE_READY] {
        client
            .call(method, serde_json::json!({}))
            .await
            .map_err(|err| format!("it isn't answering requests ({err})"))?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EdgeProbe {
    NoEdgeConfigured,
    Reachable,
    Unreachable(String),
}

fn is_no_edge_url(edge_url: &str) -> bool {
    let trimmed = edge_url.trim();
    if trimmed.is_empty() {
        return true;
    }
    reqwest::Url::parse(trimmed)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| host.eq_ignore_ascii_case("local.invalid"))
}

async fn probe_edge(edge_url: &str) -> EdgeProbe {
    if is_no_edge_url(edge_url) {
        return EdgeProbe::NoEdgeConfigured;
    }
    let url = format!("{}/releases/latest.txt", edge_url.trim_end_matches('/'));
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return EdgeProbe::Unreachable(format!("HTTP/TLS client initialization failed: {err}"));
        }
    };
    match client.get(url).send().await {
        Ok(reply) if reply.status().is_success() => EdgeProbe::Reachable,
        Ok(reply) => EdgeProbe::Unreachable(format!("unexpected HTTP status {}", reply.status())),
        Err(err) => EdgeProbe::Unreachable(format!("HTTP/TLS request failed: {err}")),
    }
}

struct Proof {
    workspace: crate::workspace_host::WorkspaceHost,
    auth: crate::Auth,
    scope: WorkspaceScope,
    port: u16,
    token_dir: PathBuf,
    data_dir: PathBuf,
    edge_url: String,
    edge_proof_timeout: Duration,
}

impl Proof {
    async fn run(&self) -> Result<(), String> {
        self.workspace
            .read_chats()
            .map_err(|err| format!("it couldn't read its data ({err})"))?;
        answers_on_its_port(self.port, &self.token_dir, &self.data_dir).await?;
        self.verify_synced_connectivity(|| probe_edge(&self.edge_url))
            .await
    }

    async fn verify_synced_connectivity<F, Fut>(&self, probe: F) -> Result<(), String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = EdgeProbe>,
    {
        if self.scope != WorkspaceScope::Synced {
            return Ok(());
        }
        if is_no_edge_url(&self.edge_url) {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + self.edge_proof_timeout;
        loop {
            if !self.auth.state().is_signed_in()
                || self.workspace.sync_status().is_some_and(|room| room.connected)
            {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        match probe().await {
            EdgeProbe::NoEdgeConfigured => Ok(()),
            EdgeProbe::Reachable => Err("it couldn't connect to Cielon's servers".into()),
            EdgeProbe::Unreachable(reason) => Err(format!(
                "it couldn't reach Cielon's servers ({reason})"
            )),
        }
    }
}

pub(crate) fn prove_and_commit(
    core: &EngineCore,
    config: &EngineConfig,
    actual_port: u16,
    token_dir: &Path,
) {
    let Some(trial) = transaction::current_trial() else {
        return;
    };
    // A real profile is now booting; cancel any profileless fallback commit so
    // the full profile Proof::run() gates commit_trial() and never double-commits.
    coordinator().cancel_profileless();
    let proof = Proof {
        workspace: core.workspace.clone(),
        auth: core.auth(),
        scope: core.workspace_scope(),
        port: actual_port,
        token_dir: token_dir.to_path_buf(),
        data_dir: config.data_dir.clone(),
        edge_url: config.edge_url.clone(),
        edge_proof_timeout: EDGE_PROOF,
    };
    let doc_host = core.doc_host.clone();
    let sessions = core.sessions.clone();
    let updater = core.updater();
    tokio::spawn(async move {
        tracing::info!(id = %trial.id, version = %trial.target, left = ?trial.remaining(), "proving this update is ready");
        if let Err(why) = proof.run().await {
            fail(&proof.data_dir, &format!("The new version started, but {why}."));
        }
        tokio::time::sleep(SETTLE).await;
        if coordinator().try_claim(&trial.id) {
            if let Err(err) = transaction::commit_trial() {
                tracing::error!(error = %format!("{err:#}"), "couldn't commit the update");
                fail(&proof.data_dir, "The new version couldn't be saved as the current one.");
            }
            tracing::info!(version = %trial.target, "update committed");
        } else {
            tracing::info!(id = %trial.id, "update trial already committed by sibling path");
        }
        if let Some(updater) = &updater {
            updater.refresh_update_report();
            updater.check_now();
        }
        match tokio::task::spawn_blocking(move || sessions.recover_stale()).await {
            Ok(Ok(0)) => {}
            Ok(Ok(recovered)) => tracing::info!(recovered, "stale sessions recovered after the update"),
            Ok(Err(err)) => tracing::error!(error = %err, "stale-session recovery failed"),
            Err(err) => tracing::error!(error = %err, "stale-session recovery panicked"),
        }
        crate::wake_update::finished("updated");
        doc_host.lift_quiesce();
        tokio::time::sleep(TIDY_AFTER).await;
        transaction::tidy_latest(&proof.data_dir);
    });
}

pub(crate) fn commit_without_a_profile(
    config: &EngineConfig,
    actual_port: u16,
    token_dir: &Path,
) {
    let Some(trial) = transaction::current_trial() else {
        return;
    };
    let cancel = coordinator().register_profileless();
    let (port, token_dir, data_dir) = (
        actual_port,
        token_dir.to_path_buf(),
        config.data_dir.clone(),
    );
    tokio::spawn(async move {
        let token_file = cielon_rpc::ipc_auth::token_path(&token_dir);
        let answered = tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            client = cielon_rpc::connect_ipc_with_token_file(port, Some(&token_file), Some(&data_dir)) => {
                match client {
                    Ok(client) => client
                        .call(cielon_rpc::methods::ENGINE_INFO, serde_json::json!({}))
                        .await
                        .map(drop)
                        .map_err(|err| err.to_string()),
                    Err(err) => Err(err.to_string()),
                }
            }
        };
        if cancel.is_cancelled() {
            return;
        }
        if let Err(why) = answered {
            fail(&data_dir, &format!("The new version started, but it isn't answering on its port ({why})."));
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(SETTLE) => {}
        }
        if cancel.is_cancelled() || !coordinator().try_claim(&trial.id) {
            return;
        }
        if let Err(err) = transaction::commit_trial() {
            tracing::error!(error = %format!("{err:#}"), "couldn't commit the update");
            fail(&data_dir, "The new version couldn't be saved as the current one.");
        }
        tokio::time::sleep(TIDY_AFTER).await;
        transaction::tidy_latest(&data_dir);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(dir: &Path, phase: &str) {
        std::fs::write(
            dir.join("update-transaction.json"),
            serde_json::json!({
                "id": "abc", "from": "1.0.0", "target": "2.0.0",
                "layout": {"versioned": {"app_root": "/nowhere"}},
                "phase": phase,
                "restart": "relaunch",
                "requestedAt": 1, "deadlineSecs": 60,
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn an_embedded_engine_keeps_out_of_databases_mid_update() {
        let dir = tempfile::tempdir().unwrap();
        assert!(refuse_mid_update(dir.path()).is_ok(), "no update");
        for (phase, refused) in [
            ("requested", false),
            ("trial", true),
            ("restoring", true),
            ("updated", false),
            ("rolledBack", false),
            ("failed", false),
        ] {
            record(dir.path(), phase);
            assert_eq!(refuse_mid_update(dir.path()).is_err(), refused, "{phase}");
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn update_locks_cover_root_and_every_profile_engine_lock() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("profiles/local");
        let org = dir.path().join("orgs/org_1/user_1");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&org).unwrap();

        let sibling = InstanceLock::acquire(&org).expect("sibling org lock");
        let err = acquire_all_locks(dir.path(), Duration::from_millis(50)).unwrap_err();
        assert!(err.to_string().contains("already running"), "{err:#}");
        // Failed acquisition must not leak the root or local lock.
        assert_eq!(InstanceLock::holder(dir.path()), None);
        assert_eq!(InstanceLock::holder(&local), None);
        drop(sibling);

        let all = acquire_all_locks(dir.path(), Duration::from_secs(2)).expect("acquire all");
        assert_eq!(all.len(), 3);
        assert!(InstanceLock::holder(dir.path()).is_some());
        assert!(InstanceLock::holder(&local).is_some());
        assert!(InstanceLock::holder(&org).is_some());
        drop(all);

        assert_eq!(InstanceLock::holder(dir.path()), None);
        assert_eq!(InstanceLock::holder(&local), None);
        assert_eq!(InstanceLock::holder(&org), None);
    }

    fn test_auth(dir: &Path, edge_url: &str, signed_in: bool) -> crate::Auth {
        let mut cfg = crate::AuthConfig::new(edge_url, dir.to_path_buf());
        if signed_in {
            cfg.dev_user_id = "user-trial".into();
            cfg.workos_client_id = None;
        } else {
            cfg.workos_client_id = Some("client_test_signed_out".into());
        }
        let auth = crate::Auth::new(cfg);
        assert_eq!(auth.state().is_signed_in(), signed_in);
        auth
    }

    #[tokio::test]
    async fn proof_distinguishes_local_and_no_edge_from_broken_http_tls_stack() {
        let dir = tempfile::tempdir().unwrap();
        let registry = std::sync::Arc::new(crate::default_registry());
        let core = crate::EngineCore::assemble(
            dir.path(),
            registry,
            cielon_proto::HarnessId::Mock,
            None,
        )
        .unwrap();

        let make_proof = |scope: WorkspaceScope, edge_url: &str, signed_in: bool| {
            let auth = test_auth(dir.path(), edge_url, signed_in);
            Proof {
                workspace: core.workspace.clone(),
                auth,
                scope,
                port: 0,
                token_dir: dir.path().to_path_buf(),
                data_dir: dir.path().to_path_buf(),
                edge_url: edge_url.into(),
                edge_proof_timeout: Duration::from_millis(20),
            }
        };

        // 1. Local scope skips Edge proof cleanly.
        make_proof(WorkspaceScope::Local, "https://edge.cielon.dev", true)
            .verify_synced_connectivity(|| async {
                panic!("local scope must not probe edge")
            })
            .await
            .expect("local scope passes");

        // 2. Explicit no-edge URL (local.invalid / empty) skips Edge proof cleanly.
        for no_edge in ["", "https://local.invalid"] {
            make_proof(WorkspaceScope::Synced, no_edge, true)
                .verify_synced_connectivity(|| async {
                    panic!("no-edge URL must not probe edge")
                })
                .await
                .expect("no-edge synced scope passes");
        }

        // 3. Signed-out synced profile passes without requiring sync room.
        make_proof(WorkspaceScope::Synced, "https://edge.cielon.dev", false)
            .verify_synced_connectivity(|| async {
                panic!("signed-out synced profile must not probe edge")
            })
            .await
            .expect("signed-out synced passes");

        // 4. Signed-in synced profile when Edge IS reachable but sync failed -> Err.
        let err = make_proof(WorkspaceScope::Synced, "https://edge.cielon.dev", true)
            .verify_synced_connectivity(|| async { EdgeProbe::Reachable })
            .await
            .unwrap_err();
        assert!(err.contains("couldn't connect"), "{err}");

        // 5. Signed-in synced profile when HTTP/TLS probe fails (what used to return edge_answers() == false) -> MUST FAIL!
        let err = make_proof(WorkspaceScope::Synced, "https://edge.cielon.dev", true)
            .verify_synced_connectivity(|| async {
                EdgeProbe::Unreachable("HTTP/TLS request failed: invalid peer certificate".into())
            })
            .await
            .unwrap_err();
        assert!(err.contains("HTTP/TLS"), "{err}");

        core.shutdown().await;
    }

    #[test]
    fn commit_coordinator_prevents_double_commit_and_cancels_profileless_fallback() {
        let coord = CommitCoordinator::default();
        let token = coord.register_profileless();
        assert!(!token.is_cancelled());

        // When prove_and_commit starts, the profileless fallback is immediately cancelled.
        coord.cancel_profileless();
        assert!(token.is_cancelled());

        // Single-flight claim per trial id ensures commit_trial() runs at most once.
        assert!(coord.try_claim("trial-1"));
        assert!(!coord.try_claim("trial-1"));
        assert!(coord.try_claim("trial-2"));
    }
}
