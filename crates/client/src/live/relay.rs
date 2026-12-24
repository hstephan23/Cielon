use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use cielon_proto::CheckoutChangeRequestStatus;
use cielon_rpc::{LinkCache, LinkCacheConfig, PeerLiveness, RpcError, methods};

use super::{Bearer, b64};
use crate::client::ClientInner;
use crate::error::{ClientError, Result};
use crate::rpc::ProgressFn;
use crate::{lock, now_ms};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const UPLOAD_SLICE_BYTES: usize = 510_000;
const UPLOAD_PARALLEL: usize = 3;
const DARK_AFTER_MS: i64 = 5 * 60_000;
const LIVENESS_WARMUP_MS: i64 = 60_000;
const WATCH_RETRY_MIN: Duration = Duration::from_millis(500);

pub(crate) fn is_idempotent_read_method(method: &str) -> bool {
    matches!(
        method,
        methods::VOICE_CAPABILITIES_V2
            | methods::LIST_HARNESSES
            | methods::LIST_ACP_REGISTRY
            | methods::GET_ACP_AGENT_ENV
            | methods::GET_ACP_AGENT_SIGN_IN
            | methods::GET_TITLE_SETTINGS
            | methods::GET_COMMIT_CREDIT
            | methods::GET_NATIVE_SUBAGENTS
            | methods::GET_CODE_MODE
            | methods::GET_ZERON_MCP_ONLY
            | methods::LIST_MODELS
            | methods::LIST_SKILLS
            | methods::LIST_COMMANDS
            | methods::SYNC_STATUS
            | methods::LOCAL_DEVICE
            | methods::ENGINE_INFO
            | methods::DEVICE_STATS
            | methods::ENGINE_READY
            | methods::GET_BACKGROUND_SETTINGS
            | methods::QUIT_CHECK
            | methods::AUTH_STATUS
            | methods::LIST_ORGS
            | methods::NATIVE_IDENTITY
            | methods::LIST_INVITE_LINKS
            | methods::LIST_JOIN_REQUESTS
            | methods::LIST_NATIVE_DEVICES
            | methods::LOCAL_IMPORT_STATUS
            | methods::LIST_REPOS
            | methods::LIST_BRANCHES
            | methods::LIST_REFS
            | methods::LIST_GIT_HISTORY
            | methods::SEARCH_GIT_HISTORY
            | methods::RESOLVE_GIT_AVATARS
            | methods::LIST_FOLDERS
            | methods::WORKTREE_STORAGE
            | methods::GET_WORKTREE_SETTINGS
            | methods::LIST_DRIVES
            | methods::SEARCH_HOME_FOLDERS
            | methods::SEARCH_FILES
            | methods::LIST_WORKSPACE_DIRECTORY
            | methods::SEARCH_WORKSPACE_FILES
            | methods::SEARCH_WORKSPACE_CONTENT
            | methods::READ_WORKSPACE_IMAGE
            | methods::READ_WORKSPACE_FILE
            | methods::LIST_PROJECT_ACTIONS
            | methods::READ_BACKGROUND_TASK_OUTPUT
            | methods::LIST_DELEGATED_TASKS
            | methods::GET_NAVIGATOR_SETTINGS
            | methods::LIST_CREW
            | methods::GET_MISSION_BOARD
            | methods::GET_ASYNC_DELEGATION
            | methods::READ_TOOL_OUTPUT
            | methods::TERMINAL_STATUS
            | methods::READ_COMMAND_OUTPUT
            | methods::LIST_BACKGROUND_COMMANDS
            | methods::LIST_CHANGE_REQUEST_PAGE
            | methods::GET_CHANGE_REQUEST_REPOSITORY
            | methods::GET_CHANGE_REQUEST
            | methods::GET_CHANGE_REQUEST_DIFF
            | methods::GET_CHECKOUT_DIFF
            | methods::GET_CHECKOUT_FILE_DIFF_TEXT
            | methods::LIST_AGENT_ACCOUNTS
            | methods::POLL_AGENT_LOGIN
            | methods::READ_ATTACHMENT_CHUNK
            | methods::READ_CHAT_IMAGE_CHUNK
            | methods::FETCH_TOOL_BLOB
            | methods::UPDATE_STATUS
            | methods::CLOUD_STATUS
            | methods::CLOUD_SESSIONS
            | methods::CLOUD_USAGE
            | methods::BILLING_STATUS
            | methods::VAULT_STATUS
            | methods::GITHUB_ACCOUNTS
            | methods::LIST_GITHUB_REPOS
            | methods::LIST_CLOUD_BRANCHES
            | methods::ORG_CLOUD_MEMBER_USAGE
            | methods::ORG_SIGNING_KEYS_LIST
            | methods::ORG_CATALOG_LIST
    )
}

pub(crate) fn deadline(method: &str) -> Duration {
    match method {
        methods::CREATE_WORKTREE => Duration::from_secs(120),
        methods::LIST_MODELS => Duration::from_secs(100),
        methods::UPLOAD_COMMIT => Duration::from_secs(150),
        _ => CALL_TIMEOUT,
    }
}

fn map_rpc(device_id: &str, method: &str, err: RpcError) -> ClientError {
    match err {
        RpcError::UnknownMethod(m) => ClientError::Unsupported(format!("{m} on {device_id}")),
        RpcError::BadParams(m)
        | RpcError::Failed(m)
        | RpcError::Capability(m)
        | RpcError::PermissionDenied(m) => {
            ClientError::HostError(format!("{method}: {m}"))
        }
        RpcError::Transport(m) => ClientError::HostUnavailable(format!("{device_id}: {m}")),
        RpcError::Closed => ClientError::HostUnavailable(format!("{device_id}: connection closed")),
    }
}

pub(crate) struct Relay {
    links: Arc<LinkCache>,
    watches: Mutex<HashMap<WatchKey, CancellationToken>>,
    alive: tokio::sync::watch::Sender<u64>,
    unsupported: Mutex<HashSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct WatchKey {
    pub device_id: String,
    pub cwd: String,
    pub branch: String,
}

pub(crate) fn build_link_cache_config(
    weak: Weak<ClientInner>,
    edge: &str,
    org_id: &str,
    bearer: Bearer,
) -> LinkCacheConfig {
    let started = now_ms();
    let mut config = LinkCacheConfig::new(edge, Arc::new(bearer));
    config.org_id = Some(org_id.trim().to_string()).filter(|s| !s.is_empty());
    config.liveness = Some(Arc::new(move |device_id: &str| {
        let Some(inner) = weak.upgrade() else {
            return PeerLiveness::Unknown;
        };
        let now = now_ms();
        match inner.workspace.presence().get(device_id) {
            Some(at) if now - at < crate::connectivity::PRESENCE_FRESH_MS => PeerLiveness::Live,
            seen => {
                let registry_live = inner.live().is_some_and(|l| {
                    let posture = l.registry_posture();
                    posture.connected && posture.synced
                });
                let stale = seen.is_none_or(|at| now - at >= DARK_AFTER_MS);
                if registry_live && stale && now - started >= LIVENESS_WARMUP_MS {
                    PeerLiveness::Dark
                } else {
                    PeerLiveness::Unknown
                }
            }
        }
    }));
    config
}

impl Relay {
    pub(crate) async fn voice_transport(
        &self,
        device_id: &str,
    ) -> Result<Arc<cielon_voice_session::RpcTransport>> {
        let client = self
            .links
            .client(device_id)
            .await
            .map_err(|e| map_rpc(device_id, methods::VOICE_CAPABILITIES_V2, e))?;
        Ok(Arc::new(cielon_voice_session::RpcTransport {
            client,
            host: device_id.into(),
        }))
    }

    pub(crate) fn new(
        inner: &Arc<ClientInner>,
        edge: &str,
        org_id: &str,
        bearer: Bearer,
    ) -> Self {
        let config = build_link_cache_config(Arc::downgrade(inner), edge, org_id, bearer);
        let links = {
            let _runtime = inner.runtime.enter();
            LinkCache::new(config)
        };
        Self {
            links,
            watches: Mutex::new(HashMap::new()),
            alive: tokio::sync::watch::Sender::new(0),
            unsupported: Mutex::new(HashSet::new()),
        }
    }

    pub(crate) fn release(&self) {
        self.stop_watches();
        self.links.close_all();
    }

    pub(crate) fn shutdown(&self) {
        self.links.disconnect_all();
        for (_, token) in lock(&self.watches).drain() {
            token.cancel();
        }
    }

    pub(crate) fn peer_alive(&self, device_id: &str) {
        self.links.reset_cooldown(device_id);
        self.alive.send_modify(|beats| *beats = beats.wrapping_add(1));
    }

    pub(crate) async fn call(&self, device_id: &str, method: &str, params: Value) -> Result<Value> {
        let timeout = deadline(method);
        let max_attempts = if is_idempotent_read_method(method) {
            2
        } else {
            1
        };
        for attempt in 0..max_attempts {
            let client = self
                .links
                .client(device_id)
                .await
                .map_err(|e| map_rpc(device_id, method, e))?;
            match tokio::time::timeout(timeout, client.call(method, params.clone())).await {
                Ok(Ok(value)) => return Ok(value),
                Ok(Err(err @ (RpcError::Closed | RpcError::Transport(_)))) => {
                    self.links.invalidate(device_id);
                    if attempt + 1 >= max_attempts {
                        return Err(map_rpc(device_id, method, err));
                    }
                }
                Ok(Err(err)) => return Err(map_rpc(device_id, method, err)),
                Err(_) => {
                    self.links.invalidate(device_id);
                    return Err(ClientError::HostUnavailable(format!(
                        "{method} on {device_id} timed out"
                    )));
                }
            }
        }
        unreachable!("the final attempt always returns")
    }

    pub(crate) async fn subscribe(
        &self,
        device_id: &str,
        method: &str,
        params: Value,
    ) -> Result<cielon_rpc::RpcSubscription> {
        let client = self
            .links
            .client(device_id)
            .await
            .map_err(|e| map_rpc(device_id, method, e))?;
        match tokio::time::timeout(CALL_TIMEOUT, client.subscribe_checked(method, params)).await {
            Ok(Ok(subscription)) => Ok(subscription),
            Ok(Err(err)) => {
                if matches!(err, RpcError::Closed | RpcError::Transport(_)) {
                    self.links.invalidate(device_id);
                }
                Err(map_rpc(device_id, method, err))
            }
            Err(_) => {
                self.links.invalidate(device_id);
                Err(ClientError::HostUnavailable(format!(
                    "{method} on {device_id} timed out"
                )))
            }
        }
    }

    pub(crate) async fn upload(
        &self,
        device_id: &str,
        upload_id: &str,
        file_name: &str,
        data: &[u8],
        progress: Option<ProgressFn>,
    ) -> Result<String> {
        let slices: Vec<&[u8]> = if data.is_empty() {
            vec![&[][..]]
        } else {
            data.chunks(UPLOAD_SLICE_BYTES).collect()
        };
        let total = slices.len();
        let done = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let report = |done: usize| {
            if let Some(progress) = &progress {
                progress((done as f64 / total as f64).min(0.99));
            }
        };
        report(0);
        let mut next = 0usize;
        while next < total {
            let batch: Vec<(usize, &[u8])> = slices
                .iter()
                .enumerate()
                .skip(next)
                .take(UPLOAD_PARALLEL)
                .map(|(i, s)| (i, *s))
                .collect();
            next += batch.len();
            let calls = batch.into_iter().map(|(seq, slice)| {
                let done = done.clone();
                let report = &report;
                async move {
                    let params =
                        json!({ "uploadId": upload_id, "seq": seq, "data": b64::encode(slice) });
                    let mut last = None;
                    for attempt in 0..3u64 {
                        if attempt > 0 {
                            tokio::time::sleep(Duration::from_millis(
                                50 * attempt * (seq as u64 + 1),
                            ))
                            .await;
                        }
                        match self
                            .call(device_id, methods::UPLOAD_CHUNK, params.clone())
                            .await
                        {
                            Ok(_) => {
                                let now =
                                    done.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
                                report(now);
                                return Ok(());
                            }
                            Err(
                                err @ (ClientError::Unsupported(_) | ClientError::HostError(_)),
                            ) => return Err(err),
                            Err(err) => last = Some(err),
                        }
                    }
                    Err(last.unwrap_or(ClientError::HostUnavailable(device_id.to_owned())))
                }
            });
            for result in futures::future::join_all(calls).await {
                result?;
            }
        }
        let reply = self
            .call(
                device_id,
                methods::UPLOAD_COMMIT,
                json!({ "uploadId": upload_id, "fileName": file_name }),
            )
            .await?;
        if let Some(progress) = &progress {
            progress(1.0);
        }
        reply
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ClientError::HostError("UploadCommit returned no path".into()))
    }

    pub(crate) async fn read_attachment(&self, device_id: &str, path: &str) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut offset: u64 = 0;
        for _ in 0..1000 {
            let reply = self
                .call(
                    device_id,
                    methods::READ_ATTACHMENT_CHUNK,
                    json!({ "path": path, "offset": offset }),
                )
                .await?;
            let data = reply
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default();
            out.extend(
                b64::decode(data)
                    .ok_or_else(|| ClientError::HostError("bad attachment chunk".into()))?,
            );
            if reply.get("done").and_then(Value::as_bool).unwrap_or(true) {
                return Ok(out);
            }
            let next = reply
                .get("nextOffset")
                .and_then(Value::as_u64)
                .unwrap_or(offset);
            if next <= offset {
                return Err(ClientError::HostError(
                    "attachment read made no progress".into(),
                ));
            }
            offset = next;
        }
        Err(ClientError::HostError("attachment too large".into()))
    }

    pub(crate) fn clear_unsupported(&self) {
        lock(&self.unsupported).clear();
    }

    pub(crate) fn reconcile_watches(&self, inner: &Arc<ClientInner>, targets: HashSet<WatchKey>) {
        let unsupported = lock(&self.unsupported).clone();
        let mut watches = lock(&self.watches);
        watches.retain(|key, token| {
            let keep = targets.contains(key) && !unsupported.contains(&key.device_id);
            if !keep {
                token.cancel();
            }
            keep
        });
        for key in targets {
            if watches.contains_key(&key) || unsupported.contains(&key.device_id) {
                continue;
            }
            let token = CancellationToken::new();
            watches.insert(key.clone(), token.clone());
            spawn_watch(&inner.runtime, Arc::downgrade(inner), key, token);
        }
    }

    pub(crate) fn stop_watches(&self) {
        for (_, token) in lock(&self.watches).drain() {
            token.cancel();
        }
    }
}

const WATCH_RETRY_MAX: Duration = Duration::from_secs(120);

fn next_watch_retry(wait: Duration) -> Duration {
    (wait * 2).min(WATCH_RETRY_MAX)
}

fn spawn_watch(
    runtime: &tokio::runtime::Handle,
    weak: Weak<ClientInner>,
    key: WatchKey,
    cancel: CancellationToken,
) {
    runtime.spawn(async move {
        let mut backoff = WATCH_RETRY_MIN;
        loop {
            if cancel.is_cancelled() {
                return;
            }
            let Some(inner) = weak.upgrade() else { return };
            let Some(live) = inner.live() else { return };
            let links = live.relay.links.clone();
            let mut alive = live.relay.alive.subscribe();
            let fresh = inner.presence_fresh(&key.device_id);
            drop(inner);
            if !fresh {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = alive.changed() => backoff = WATCH_RETRY_MIN,
                }
                continue;
            }
            let result = async {
                let client = links.client(&key.device_id).await?;
                client
                    .subscribe_checked(
                        methods::WATCH_CHECKOUT_CHANGE_REQUEST,
                        json!({ "cwd": key.cwd, "branch": key.branch }),
                    )
                    .await
            };
            let subscription = tokio::select! {
                _ = cancel.cancelled() => return,
                result = result => result,
            };
            match subscription {
                Ok(mut stream) => loop {
                    let item = tokio::select! {
                        _ = cancel.cancelled() => return,
                        item = stream.recv() => item,
                    };
                    let Some(item) = item else { break };
                    let Ok(status) = serde_json::from_value::<CheckoutChangeRequestStatus>(item)
                    else {
                        continue;
                    };
                    if status.device_id != key.device_id || status.cwd != key.cwd {
                        continue;
                    }
                    backoff = WATCH_RETRY_MIN;
                    let Some(inner) = weak.upgrade() else { return };
                    inner.workspace.put_change_request(status);
                    inner.recompute_workspace();
                },
                Err(RpcError::UnknownMethod(_)) => {
                    if let Some(inner) = weak.upgrade()
                        && let Some(live) = inner.live()
                    {
                        lock(&live.relay.unsupported).insert(key.device_id.clone());
                    }
                    return;
                }
                Err(RpcError::Closed | RpcError::Transport(_)) => links.invalidate(&key.device_id),
                Err(_) => {}
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(backoff) => {}
                _ = alive.changed() => backoff = WATCH_RETRY_MIN / 2,
            }
            backoff = next_watch_retry(backoff);
        }
    });
}

#[cfg(test)]
mod watch_retry_tests {
    use super::*;

    #[test]
    fn a_host_thats_away_is_retried_ever_more_slowly() {
        let mut wait = Duration::from_millis(500);
        let mut waits = Vec::new();
        for _ in 0..10 {
            wait = next_watch_retry(wait);
            waits.push(wait);
        }
        assert_eq!(waits[0], Duration::from_secs(1));
        assert_eq!(*waits.last().unwrap(), WATCH_RETRY_MAX);
        assert!(waits.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn build_link_cache_config_sets_org_id_when_non_empty() {
        let with_org =
            build_link_cache_config(Weak::new(), "https://e.sh", " org-1 ", Bearer(Weak::new()));
        assert_eq!(with_org.org_id.as_deref(), Some("org-1"));

        let empty_org =
            build_link_cache_config(Weak::new(), "https://e.sh", "", Bearer(Weak::new()));
        assert_eq!(empty_org.org_id, None);

        let blank_org =
            build_link_cache_config(Weak::new(), "https://e.sh", "   ", Bearer(Weak::new()));
        assert_eq!(blank_org.org_id, None);
    }

    #[test]
    fn idempotent_read_method_allowlist_excludes_all_mutations() {
        for mutating in [
            methods::MUTATE,
            methods::CREATE_WORKTREE,
            methods::DELETE_WORKTREE,
            methods::RUN_COMMAND,
            methods::REMOVE_HELD_SEND,
            methods::FORK_CHAT,
            methods::FORK_SIDE_CHAT,
            methods::POST_CHANGE_REQUEST_COMMENT,
            methods::RESOLVE_CHANGE_REQUEST_THREAD,
            methods::DISCARD_WORKING_TREE,
            methods::UPLOAD_COMMIT,
            methods::UPLOAD_CHUNK,
            methods::OPEN_TERMINAL,
            methods::CLOSE_TERMINAL,
            methods::QUEUE_COMMAND,
            methods::QUEUE_MESSAGE,
            methods::DELETE_ACCOUNT,
            methods::DELETE_ORG,
            "UnknownFutureMutation",
        ] {
            assert!(
                !is_idempotent_read_method(mutating),
                "mutating/unknown method {mutating} must NOT be retried on uncertain transport drop"
            );
        }

        for read_only in [
            methods::LIST_MODELS,
            methods::LIST_FOLDERS,
            methods::READ_ATTACHMENT_CHUNK,
            methods::SYNC_STATUS,
            methods::GET_MISSION_BOARD,
            methods::LIST_BRANCHES,
            methods::GET_CHANGE_REQUEST,
            methods::FETCH_TOOL_BLOB,
        ] {
            assert!(
                is_idempotent_read_method(read_only),
                "idempotent read method {read_only} should be eligible for transport retry"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relay_call_never_replays_mutations_on_transport_drop_but_retries_reads() {
        use futures::{SinkExt as _, StreamExt as _};
        use tokio_tungstenite::tungstenite::Message as WsMessage;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_methods = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_srv = seen_methods.clone();

        let server = tokio::spawn(async move {
            let mut per_method_counts: HashMap<String, usize> = HashMap::new();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    continue;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    let WsMessage::Binary(bytes) = msg else {
                        continue;
                    };
                    let Ok((hdr, payload)) = cielon_rpc::decode_device_frame(&bytes) else {
                        continue;
                    };
                    if hdr.k != cielon_rpc::device_room::RPC_KIND {
                        continue;
                    }
                    let Ok(req) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                        continue;
                    };
                    let Some(method) = req["method"].as_str().map(str::to_owned) else {
                        continue;
                    };
                    let id = req["id"].as_u64().unwrap_or(0);
                    seen_srv.lock().unwrap().push(method.clone());
                    let count = per_method_counts.entry(method).or_insert(0);
                    *count += 1;
                    if *count == 1 {
                        // Drop transport after receiving the first attempt without replying!
                        let _ = ws.close(None).await;
                        break;
                    }
                    let reply = serde_json::json!({ "id": id, "ok": { "attempt": *count } });
                    let out = cielon_rpc::encode_device_frame(
                        &cielon_rpc::DeviceFrameHeader::new(hdr.s, cielon_rpc::device_room::RPC_KIND),
                        reply.to_string().as_bytes(),
                    )
                    .unwrap();
                    let _ = ws.send(WsMessage::Binary(out)).await;
                }
            }
        });

        let links = LinkCache::new(LinkCacheConfig::new(
            format!("http://{addr}"),
            Arc::new(cielon_rpc::StaticToken("tok".into())),
        ));
        let relay = Relay {
            links,
            watches: Mutex::new(HashMap::new()),
            alive: tokio::sync::watch::Sender::new(0),
            unsupported: Mutex::new(HashSet::new()),
        };

        // 1. Mutation: transport drops on attempt 1 -> MUST NOT replay!
        let mut_err = relay
            .call("dev-1", methods::MUTATE, json!({ "op": "create" }))
            .await
            .unwrap_err();
        assert!(
            matches!(mut_err, ClientError::HostUnavailable(_)),
            "expected HostUnavailable on dropped mutation, got {mut_err:?}"
        );
        let mutate_hits = seen_methods
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.as_str() == methods::MUTATE)
            .count();
        assert_eq!(
            mutate_hits, 1,
            "MUTATE must NEVER be replayed after an uncertain transport drop"
        );

        // 2. Idempotent read: transport drops on attempt 1 -> MUST retry once and succeed!
        let read_ok = relay
            .call("dev-1", methods::LIST_MODELS, json!({}))
            .await
            .expect("idempotent read should succeed on retry after transport drop");
        assert_eq!(read_ok, json!({ "attempt": 2 }));
        let read_hits = seen_methods
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.as_str() == methods::LIST_MODELS)
            .count();
        assert_eq!(read_hits, 2);

        relay.shutdown();
        server.abort();
    }
}
