use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use futures::StreamExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinSet};
use tokio_tungstenite::tungstenite::handshake::server::{
    ErrorResponse, Request as HandshakeRequest, Response as HandshakeResponse,
};
use tokio_tungstenite::tungstenite::http::StatusCode;

use crate::ipc_auth::IpcTokens;
use crate::{ClientFrame, RpcError, RpcReply, RpcService, ServerFrame};

const MAX_LANES: usize = 64;
const LANE_QUEUE_CAP: usize = 512;
const LANE_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const LANE_CLOSE_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

fn ordered(method: &str, params: &serde_json::Value) -> Option<String> {
    matches!(
        method,
        crate::methods::WRITE_TERMINAL | crate::methods::RESIZE_TERMINAL
    )
    .then(|| params["terminalId"].as_str().unwrap_or_default().to_owned())
}

struct LaneItem {
    id: u64,
    method: String,
    params: serde_json::Value,
    cancel: oneshot::Receiver<()>,
}

struct LaneEntry {
    id: u64,
    tx: mpsc::Sender<LaneItem>,
    abort: AbortHandle,
    pending: Arc<AtomicUsize>,
    last_seq: u64,
}

struct PendingGuard(Arc<AtomicUsize>);

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn cancelled(rx: &mut oneshot::Receiver<()>) {
    if rx.await.is_err() {
        std::future::pending::<()>().await;
    }
}

async fn run_lane_item(
    service: &Arc<dyn RpcService>,
    out: &mpsc::Sender<String>,
    pending: &Arc<AtomicUsize>,
    item: LaneItem,
) {
    let _pending = PendingGuard(Arc::clone(pending));
    let mut cancel = item.cancel;
    let cancel_closed = match cancel.try_recv() {
        Ok(()) => return,
        Err(oneshot::error::TryRecvError::Closed) => true,
        Err(oneshot::error::TryRecvError::Empty) => false,
    };
    let result = if cancel_closed {
        service.handle(&item.method, item.params).await
    } else {
        tokio::select! {
            biased;
            () = cancelled(&mut cancel) => return,
            result = service.handle(&item.method, item.params) => result,
        }
    };
    respond(out.clone(), item.id, item.method, result).await;
}

#[allow(clippy::too_many_arguments)]
fn spawn_lane(
    lane_tasks: &mut JoinSet<(String, u64)>,
    terminal: String,
    lane_id: u64,
    last_seq: u64,
    queue_cap: usize,
    idle_timeout: Duration,
    service: Arc<dyn RpcService>,
    out: mpsc::Sender<String>,
) -> LaneEntry {
    let (tx, mut queued) = mpsc::channel::<LaneItem>(queue_cap);
    let pending = Arc::new(AtomicUsize::new(0));
    let lane_pending = Arc::clone(&pending);
    let task_terminal = terminal.clone();
    let abort = lane_tasks.spawn(async move {
        loop {
            match tokio::time::timeout(idle_timeout, queued.recv()).await {
                Ok(Some(item)) => {
                    run_lane_item(&service, &out, &lane_pending, item).await;
                }
                Ok(None) => break,
                Err(_) => {
                    queued.close();
                    while let Ok(item) = queued.try_recv() {
                        run_lane_item(&service, &out, &lane_pending, item).await;
                    }
                    break;
                }
            }
        }
        (task_terminal, lane_id)
    });
    LaneEntry {
        id: lane_id,
        tx,
        abort,
        pending,
        last_seq,
    }
}

fn reap_finished_lanes(
    lanes: &mut HashMap<String, LaneEntry>,
    lane_tasks: &mut JoinSet<(String, u64)>,
) {
    while let Some(done) = lane_tasks.try_join_next() {
        if let Ok((term, lid)) = done
            && lanes.get(&term).is_some_and(|lane| lane.id == lid)
        {
            lanes.remove(&term);
        }
    }
    lanes.retain(|_, lane| !lane.tx.is_closed());
}

pub async fn serve_connection(
    service: Arc<dyn RpcService>,
    out: mpsc::Sender<String>,
    inbound: mpsc::Receiver<String>,
) {
    serve_connection_with_limits(
        service,
        out,
        inbound,
        MAX_LANES,
        LANE_QUEUE_CAP,
        LANE_IDLE_TIMEOUT,
        LANE_CLOSE_DRAIN_TIMEOUT,
    )
    .await;
}

async fn serve_connection_with_limits(
    service: Arc<dyn RpcService>,
    out: mpsc::Sender<String>,
    mut inbound: mpsc::Receiver<String>,
    max_lanes: usize,
    queue_cap: usize,
    idle_timeout: Duration,
    close_drain_timeout: Duration,
) {
    let mut running: HashMap<u64, AbortHandle> = HashMap::new();
    let mut lane_cancels: HashMap<u64, oneshot::Sender<()>> = HashMap::new();
    let mut lanes: HashMap<String, LaneEntry> = HashMap::new();
    let mut lane_tasks: JoinSet<(String, u64)> = JoinSet::new();
    let mut next_lane_id: u64 = 0;
    let mut access_seq: u64 = 0;

    loop {
        let payload = tokio::select! {
            payload = inbound.recv() => match payload {
                Some(payload) => payload,
                None => break,
            },
            Some(done) = lane_tasks.join_next(), if !lane_tasks.is_empty() => {
                if let Ok((term, lid)) = done
                    && lanes.get(&term).is_some_and(|lane| lane.id == lid)
                {
                    lanes.remove(&term);
                }
                continue;
            }
        };
        for line in payload.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let frame: ClientFrame = match serde_json::from_str(line) {
                Ok(frame) => frame,
                Err(err) => {
                    tracing::warn!(error = %err, "rpc: dropping malformed client frame");
                    continue;
                }
            };
            running.retain(|_, task| !task.is_finished());
            lane_cancels.retain(|_, tx| !tx.is_closed());
            if frame.cancel {
                if let Some(task) = running.remove(&frame.id) {
                    task.abort();
                }
                if let Some(cancel) = lane_cancels.remove(&frame.id) {
                    let _ = cancel.send(());
                }
                continue;
            }
            let Some(method) = frame.method else {
                tracing::warn!(id = frame.id, "rpc: frame has neither method nor cancel");
                continue;
            };
            if let Some(terminal) = ordered(&method, &frame.params) {
                access_seq = access_seq.wrapping_add(1);
                reap_finished_lanes(&mut lanes, &mut lane_tasks);
                let (cancel_tx, cancel_rx) = oneshot::channel();
                let mut pending_item = Some(LaneItem {
                    id: frame.id,
                    method,
                    params: frame.params,
                    cancel: cancel_rx,
                });
                let mut delivered = false;
                let mut full_item: Option<LaneItem> = None;
                let mut remove_closed = false;

                if let Some(lane) = lanes.get_mut(&terminal) {
                    lane.last_seq = access_seq;
                    lane.pending.fetch_add(1, Ordering::AcqRel);
                    let item = pending_item.take().expect("lane item present");
                    match lane.tx.try_send(item) {
                        Ok(()) => {
                            delivered = true;
                        }
                        Err(mpsc::error::TrySendError::Full(rejected)) => {
                            lane.pending.fetch_sub(1, Ordering::AcqRel);
                            full_item = Some(rejected);
                        }
                        Err(mpsc::error::TrySendError::Closed(returned)) => {
                            lane.pending.fetch_sub(1, Ordering::AcqRel);
                            remove_closed = true;
                            pending_item = Some(returned);
                        }
                    }
                }
                if remove_closed {
                    lanes.remove(&terminal);
                }

                if let Some(item) = pending_item {
                    if lanes.len() >= max_lanes {
                        let victim = lanes
                            .iter()
                            .filter(|(_, lane)| lane.pending.load(Ordering::Acquire) == 0)
                            .min_by_key(|(_, lane)| lane.last_seq)
                            .map(|(term, _)| term.clone());
                        if let Some(term) = victim
                            && let Some(evicted) = lanes.remove(&term)
                        {
                            drop(evicted.tx);
                            evicted.abort.abort();
                        }
                    }
                    if lanes.len() >= max_lanes {
                        tokio::spawn(respond(
                            out.clone(),
                            item.id,
                            item.method,
                            Err(RpcError::Failed("too many active terminal lanes".into())),
                        ));
                    } else {
                        next_lane_id = next_lane_id.wrapping_add(1);
                        let entry = spawn_lane(
                            &mut lane_tasks,
                            terminal.clone(),
                            next_lane_id,
                            access_seq,
                            queue_cap,
                            idle_timeout,
                            service.clone(),
                            out.clone(),
                        );
                        entry.pending.fetch_add(1, Ordering::AcqRel);
                        match entry.tx.try_send(item) {
                            Ok(()) => {
                                lanes.insert(terminal, entry);
                                delivered = true;
                            }
                            Err(mpsc::error::TrySendError::Full(rejected))
                            | Err(mpsc::error::TrySendError::Closed(rejected)) => {
                                entry.pending.fetch_sub(1, Ordering::AcqRel);
                                entry.abort.abort();
                                full_item = Some(rejected);
                            }
                        }
                    }
                }

                if delivered {
                    lane_cancels.insert(frame.id, cancel_tx);
                } else if let Some(rejected) = full_item {
                    tokio::spawn(respond(
                        out.clone(),
                        rejected.id,
                        rejected.method,
                        Err(RpcError::Failed("terminal write queue full".into())),
                    ));
                }
                continue;
            }
            let task = tokio::spawn(handle_request(
                service.clone(),
                out.clone(),
                frame.id,
                method,
                frame.params,
            ));
            running.insert(frame.id, task.abort_handle());
        }
    }
    for (_, task) in running {
        task.abort();
    }
    lanes.clear();
    drop(lane_cancels);
    let _ = tokio::time::timeout(close_drain_timeout, async {
        while lane_tasks.join_next().await.is_some() {}
    })
    .await;
    lane_tasks.abort_all();
    while lane_tasks.join_next().await.is_some() {}
}

async fn handle_request(
    service: Arc<dyn RpcService>,
    out: mpsc::Sender<String>,
    id: u64,
    method: String,
    params: serde_json::Value,
) {
    let result = service.handle(&method, params).await;
    respond(out, id, method, result).await;
}

async fn respond(
    out: mpsc::Sender<String>,
    id: u64,
    method: String,
    result: Result<RpcReply, RpcError>,
) {
    let send = |frame: ServerFrame| {
        let out = out.clone();
        async move {
            match serde_json::to_string(&frame) {
                Ok(json) => out.send(json).await.map_err(|_| RpcError::Closed),
                Err(err) => {
                    tracing::error!(error = %err, "rpc: failed to serialize server frame");
                    Err(RpcError::Closed)
                }
            }
        }
    };
    match result {
        Ok(RpcReply::Value(value)) => {
            let _ = send(ServerFrame {
                id,
                ok: Some(value),
                ..Default::default()
            })
            .await;
        }
        Ok(RpcReply::Stream(mut stream)) => {
            if method == crate::methods::WATCH_CHECKOUT_CHANGE_REQUEST
                && send(ServerFrame {
                    id,
                    ok: Some(serde_json::json!({ "stream": true })),
                    ..Default::default()
                })
                .await
                .is_err()
            {
                return;
            }
            while let Some(item) = stream.next().await {
                if send(ServerFrame {
                    id,
                    item: Some(item),
                    ..Default::default()
                })
                .await
                .is_err()
                {
                    return;
                }
            }
            let _ = send(ServerFrame {
                id,
                done: true,
                ..Default::default()
            })
            .await;
        }
        Err(err) => {
            let _ = send(ServerFrame {
                id,
                err: Some(err.to_string()),
                ..Default::default()
            })
            .await;
        }
    }
}

#[derive(Default)]
pub struct IpcActivity {
    active_clients: AtomicUsize,
    pending_handshakes: AtomicUsize,
    rejecting: AtomicBool,
    epoch: AtomicU64,
}

impl IpcActivity {
    pub fn active_clients(&self) -> usize {
        self.active_clients.load(Ordering::Acquire)
    }

    pub fn has_clients_or_handshakes(&self) -> bool {
        self.active_clients.load(Ordering::SeqCst) > 0
            || self.pending_handshakes.load(Ordering::SeqCst) > 0
    }

    pub fn reject_new_connections(&self) {
        self.rejecting.store(true, Ordering::SeqCst);
    }

    pub fn resume_new_connections(&self) {
        self.rejecting.store(false, Ordering::SeqCst);
    }

    pub fn is_rejecting_new_connections(&self) -> bool {
        self.rejecting.load(Ordering::SeqCst)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    pub fn note_activity(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn enter_handshake(self: &Arc<Self>) -> Option<HandshakeGuard> {
        if self.rejecting.load(Ordering::SeqCst) {
            return None;
        }
        self.pending_handshakes.fetch_add(1, Ordering::SeqCst);
        if self.rejecting.load(Ordering::SeqCst) {
            self.pending_handshakes.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(HandshakeGuard(Arc::clone(self)))
    }

    fn enter_client(self: &Arc<Self>) -> ClientGuard {
        self.active_clients.fetch_add(1, Ordering::SeqCst);
        self.note_activity();
        ClientGuard(Arc::clone(self))
    }
}

struct HandshakeGuard(Arc<IpcActivity>);

impl Drop for HandshakeGuard {
    fn drop(&mut self) {
        self.0.pending_handshakes.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ClientGuard(Arc<IpcActivity>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.active_clients.fetch_sub(1, Ordering::SeqCst);
        self.0.note_activity();
    }
}

pub async fn serve_ws_listener(listener: TcpListener, service: Arc<dyn RpcService>, token: String) {
    let tokens = match crate::ipc_auth::generate_token() {
        Ok(agent) => IpcTokens { full: token, agent },
        Err(err) => {
            tracing::error!(error = %err, "rpc: no randomness for the agent token; not serving");
            return;
        }
    };
    serve_ws_listener_scoped(listener, service, tokens).await
}

pub async fn serve_ws_listener_scoped(listener: TcpListener, service: Arc<dyn RpcService>, tokens: IpcTokens) {
    serve_ws_listener_scoped_tracked(listener, service, tokens, None).await
}

pub async fn serve_ws_listener_scoped_tracked(
    listener: TcpListener,
    service: Arc<dyn RpcService>,
    tokens: IpcTokens,
    activity: Option<Arc<IpcActivity>>,
) {
    let tokens = Arc::new(tokens);
    loop {
        match listener.accept().await {
            Ok((stream, peer)) => {
                let handshake = match activity.as_ref() {
                    Some(activity) => match activity.enter_handshake() {
                        Some(guard) => Some(guard),
                        None => {
                            tracing::debug!(%peer, "rpc: rejecting IPC connection during shutdown");
                            drop(stream);
                            continue;
                        }
                    },
                    None => None,
                };
                tracing::debug!(%peer, "rpc: connection accepted");
                tokio::spawn(serve_ws_socket(
                    stream,
                    service.clone(),
                    tokens.clone(),
                    activity.clone(),
                    handshake,
                ));
            }
            Err(err) => {
                tracing::warn!(error = %err, "rpc: accept failed");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

pub(crate) struct AgentGuard {
    pub(crate) inner: Arc<dyn RpcService>,
    pub(crate) chat: Option<String>,
    pub(crate) pinned: bool,
}

const CALLING_CHAT_METHODS: [&str; 11] = [
    crate::methods::PUBLISH_VISUAL,
    crate::methods::PUBLISH_IMAGE,
    crate::methods::AWAIT_BACKGROUND,
    crate::methods::REGISTER_DELEGATED_TASK,
    crate::methods::UPDATE_DELEGATED_TASK,
    crate::methods::NOTE_HANDED,
    crate::methods::LIST_DELEGATED_TASKS,
    crate::methods::GET_MISSION_BOARD,
    crate::methods::UPSERT_MISSION_BOARD,
    crate::methods::LAND_MISSION_TASK,
    crate::methods::DISCARD_MISSION_TASK,
];

pub fn agent_service(inner: Arc<dyn RpcService>, chat: String) -> Arc<dyn RpcService> {
    let chat = (!chat.trim().is_empty()).then_some(chat);
    Arc::new(AgentGuard {
        inner,
        chat,
        pinned: true,
    })
}

#[async_trait::async_trait]
impl RpcService for AgentGuard {
    async fn handle(&self, method: &str, params: serde_json::Value) -> Result<crate::RpcReply, RpcError> {
        if !crate::agent_allowed(method) {
            tracing::warn!(method, chat = ?self.chat, "rpc: refused an agent's call outside its scope");
            return Err(RpcError::Failed(format!(
                "{method} isn't open to agents: only the person can do that, in Cielon"
            )));
        }
        if CALLING_CHAT_METHODS.contains(&method) {
            let target_chat = params.get("chatId").and_then(serde_json::Value::as_str);
            if !self.pinned
                || self.chat.as_deref().is_none_or(str::is_empty)
                || target_chat != self.chat.as_deref()
            {
                tracing::warn!(
                    method,
                    chat = ?self.chat,
                    pinned = self.pinned,
                    "rpc: refused an agent's call on another or unpinned chat"
                );
                return Err(RpcError::Failed(format!(
                    "{method} acts on the calling chat only"
                )));
            }
        }
        let caller = crate::Caller::Agent {
            chat: self.pinned.then(|| self.chat.clone()).flatten(),
        };
        crate::with_caller(caller, self.inner.handle(method, params)).await
    }
}

async fn serve_ws_socket(
    stream: TcpStream,
    service: Arc<dyn RpcService>,
    tokens: Arc<IpcTokens>,
    activity: Option<Arc<IpcActivity>>,
    handshake: Option<HandshakeGuard>,
) {
    let scope: std::sync::Mutex<Option<Option<String>>> = std::sync::Mutex::new(None);
    #[allow(clippy::result_large_err)]
    let authorize = |req: &HandshakeRequest, resp: HandshakeResponse| {
        if let Some(origin) = req.headers().get("origin") {
            tracing::warn!(
                origin = %String::from_utf8_lossy(origin.as_bytes()),
                "rpc: rejecting handshake carrying an Origin header (cross-origin browser dial)"
            );
            let mut err = ErrorResponse::new(Some("origin not allowed on local IPC".to_string()));
            *err.status_mut() = StatusCode::FORBIDDEN;
            return Err(err);
        }
        let presented = req
            .headers()
            .get(tokio_tungstenite::tungstenite::http::header::AUTHORIZATION)
            .map(|value| value.as_bytes());
        let Some(agent) = crate::ipc_auth::bearer_scope(&tokens, presented) else {
            tracing::warn!(
                presented = presented.is_some(),
                "rpc: rejecting IPC handshake without the engine's bearer token"
            );
            let mut err = ErrorResponse::new(Some(
                "missing or wrong IPC token (see {data_dir}/ipc-token)".to_string(),
            ));
            *err.status_mut() = StatusCode::UNAUTHORIZED;
            return Err(err);
        };
        if agent {
            if req.headers().get(crate::ipc_auth::CHAT_HEADER).is_some()
                || req.headers().get(crate::ipc_auth::LEGACY_CHAT_HEADER).is_some()
            {
                tracing::warn!(
                    "rpc: ignoring unauthenticated X-Cielon-Chat header on shared ipc-token-agent websocket"
                );
            }
            // Unpinned websocket connections using the shared ipc-token-agent cannot prove
            // which chat originated them; never trust a client-supplied chat header.
            *scope.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(None);
        }
        Ok(resp)
    };
    let _ = stream.set_nodelay(true);
    let ws = match tokio_tungstenite::accept_hdr_async_with_config(
        stream,
        authorize,
        Some(crate::ws::config()),
    )
    .await
    {
        Ok(ws) => ws,
        Err(err) => {
            tracing::warn!(error = %err, "rpc: websocket handshake failed");
            return;
        }
    };
    let (out_tx, out_rx) = mpsc::channel::<String>(256);
    let (in_tx, in_rx) = mpsc::channel::<String>(256);

    let pump = tokio::spawn(async move {
        if let Some(reason) = crate::ws::pump(ws, out_rx, in_tx).await {
            tracing::warn!(%reason, "rpc: lost a viewport connection");
        }
    });

    let scope = scope.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    let _client_guard = if scope.is_none() {
        activity.as_ref().map(IpcActivity::enter_client)
    } else {
        None
    };
    drop(handshake);
    let service: Arc<dyn RpcService> = match scope {
        Some(chat) => Arc::new(AgentGuard { inner: service, chat, pinned: false }),
        None => service,
    };
    serve_connection(service, out_tx, in_rx).await;
    pump.abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    struct Recorder(Mutex<Vec<(String, u64)>>);

    #[async_trait::async_trait]
    impl RpcService for Recorder {
        async fn handle(
            &self,
            _method: &str,
            params: serde_json::Value,
        ) -> Result<RpcReply, RpcError> {
            let terminal = params["terminalId"].as_str().unwrap_or_default().to_owned();
            if terminal == "stuck" {
                std::future::pending::<()>().await;
            }
            tokio::task::yield_now().await;
            let n = params["n"].as_u64().unwrap_or_default();
            self.0.lock().unwrap().push((terminal, n));
            Ok(RpcReply::Value(serde_json::json!({})))
        }
    }

    fn connect() -> (Arc<Recorder>, mpsc::Sender<String>, mpsc::Receiver<String>) {
        let recorder = Arc::new(Recorder(Mutex::new(Vec::new())));
        let (to_server, server_in) = mpsc::channel::<String>(4096);
        let (server_out, from_server) = mpsc::channel::<String>(4096);
        tokio::spawn(serve_connection(recorder.clone(), server_out, server_in));
        (recorder, to_server, from_server)
    }

    fn call(id: u64, method: &str, terminal: &str, n: u64) -> String {
        serde_json::json!({ "id": id, "method": method, "params": { "terminalId": terminal, "n": n } })
            .to_string()
    }

    fn seen(recorder: &Recorder, terminal: &str) -> Vec<u64> {
        let calls = recorder.0.lock().unwrap();
        calls.iter().filter(|(t, _)| t == terminal).map(|(_, n)| *n).collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_terminal_s_writes_and_resizes_arrive_in_the_order_sent() {
        let (recorder, to_server, mut from_server) = connect();
        const CALLS: u64 = 400;
        for n in 0..CALLS {
            let method = if n % 7 == 3 {
                crate::methods::RESIZE_TERMINAL
            } else {
                crate::methods::WRITE_TERMINAL
            };
            let terminal = if n % 3 == 0 { "b" } else { "a" };
            to_server.send(call(n + 1, method, terminal, n)).await.unwrap();
        }
        for _ in 0..CALLS {
            tokio::time::timeout(Duration::from_secs(10), from_server.recv())
                .await
                .expect("every call answered")
                .expect("connection up");
        }
        assert_eq!(seen(&recorder, "a"), (0..CALLS).filter(|n| n % 3 != 0).collect::<Vec<_>>());
        assert_eq!(seen(&recorder, "b"), (0..CALLS).filter(|n| n % 3 == 0).collect::<Vec<_>>());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stuck_terminal_holds_back_no_other() {
        let (recorder, to_server, mut from_server) = connect();
        let write = crate::methods::WRITE_TERMINAL;
        to_server.send(call(1, write, "stuck", 0)).await.unwrap();
        to_server.send(call(2, write, "stuck", 1)).await.unwrap();
        for n in 0..20 {
            to_server.send(call(10 + n, write, "free", n)).await.unwrap();
        }
        for _ in 0..20 {
            tokio::time::timeout(Duration::from_secs(10), from_server.recv())
                .await
                .expect("the free terminal's calls answered")
                .expect("connection up");
        }
        assert_eq!(seen(&recorder, "free"), (0..20).collect::<Vec<_>>());
        assert!(seen(&recorder, "stuck").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn input_sent_before_the_connection_ends_still_goes_in() {
        let (recorder, to_server, from_server) = connect();
        for n in 0..50 {
            to_server
                .send(call(n + 1, crate::methods::WRITE_TERMINAL, "a", n))
                .await
                .unwrap();
        }
        drop(to_server);
        drop(from_server);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while seen(&recorder, "a").len() < 50 {
            assert!(tokio::time::Instant::now() < deadline, "{:?}", seen(&recorder, "a"));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(seen(&recorder, "a"), (0..50).collect::<Vec<_>>());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn idle_and_closed_lanes_are_cleaned_up_and_bounded() {
        struct DropCounter(Arc<AtomicUsize>);
        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }

        struct LaneProbeService {
            in_flight: Arc<AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl RpcService for LaneProbeService {
            async fn handle(
                &self,
                _method: &str,
                params: serde_json::Value,
            ) -> Result<RpcReply, RpcError> {
                let terminal = params["terminalId"].as_str().unwrap_or_default();
                if terminal.starts_with("stuck-") {
                    self.in_flight.fetch_add(1, Ordering::SeqCst);
                    let _guard = DropCounter(Arc::clone(&self.in_flight));
                    std::future::pending::<()>().await;
                }
                Ok(RpcReply::Value(serde_json::json!({ "ok": true })))
            }
        }

        let in_flight = Arc::new(AtomicUsize::new(0));
        let service: Arc<dyn RpcService> = Arc::new(LaneProbeService {
            in_flight: Arc::clone(&in_flight),
        });
        let (to_server, server_in) = mpsc::channel::<String>(256);
        let (server_out, mut from_server) = mpsc::channel::<String>(256);
        let server = tokio::spawn(serve_connection_with_limits(
            service,
            server_out,
            server_in,
            4,
            4,
            Duration::from_millis(50),
            Duration::from_millis(100),
        ));

        let write = crate::methods::WRITE_TERMINAL;
        // 1. Sequential terminals beyond max_lanes (4) evict idle lanes cleanly.
        for n in 0..16u64 {
            to_server
                .send(call(n + 1, write, &format!("seq-{n}"), n))
                .await
                .unwrap();
            let raw = tokio::time::timeout(Duration::from_secs(5), from_server.recv())
                .await
                .expect("sequential lane replied")
                .expect("connection alive");
            let frame: ServerFrame = serde_json::from_str(&raw).unwrap();
            assert!(frame.ok.is_some(), "expected ok reply, got {frame:?}");
            tokio::task::yield_now().await;
        }

        // 2. Fill all 4 lanes with stuck calls; a 5th active lane is rejected.
        for i in 0..4u64 {
            to_server
                .send(call(100 + i, write, &format!("stuck-{i}"), i))
                .await
                .unwrap();
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while in_flight.load(Ordering::SeqCst) < 4 {
            assert!(tokio::time::Instant::now() < deadline, "stuck lanes entered");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        to_server
            .send(call(200, write, "overflow-term", 0))
            .await
            .unwrap();
        let raw = tokio::time::timeout(Duration::from_secs(5), from_server.recv())
            .await
            .expect("overflow rejected")
            .expect("connection alive");
        let frame: ServerFrame = serde_json::from_str(&raw).unwrap();
        assert_eq!(frame.id, 200);
        assert!(
            frame
                .err
                .as_deref()
                .is_some_and(|err| err.contains("too many active terminal lanes")),
            "unexpected frame: {frame:?}"
        );

        // 3. Per-lane bounded queue (cap = 4) rejects excess queued writes without blocking.
        for q in 0..6u64 {
            to_server
                .send(call(300 + q, write, "stuck-0", q))
                .await
                .unwrap();
        }
        let mut queue_full_errors = 0;
        for _ in 0..2 {
            let raw = tokio::time::timeout(Duration::from_secs(5), from_server.recv())
                .await
                .expect("queue full error returned")
                .expect("connection alive");
            let frame: ServerFrame = serde_json::from_str(&raw).unwrap();
            if frame
                .err
                .as_deref()
                .is_some_and(|err| err.contains("terminal write queue full"))
            {
                queue_full_errors += 1;
            }
        }
        assert_eq!(queue_full_errors, 2);

        // 4. Cancelling stuck-1 drops its active handler and lets its idle lane expire/free a slot.
        to_server
            .send(serde_json::json!({ "id": 101, "cancel": true }).to_string())
            .await
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while in_flight.load(Ordering::SeqCst) > 3 {
            assert!(tokio::time::Instant::now() < deadline, "cancelled stuck lane dropped");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Allow idle_timeout (50ms) to reap the now-idle cancelled lane cleanly.
        tokio::time::sleep(Duration::from_millis(100)).await;
        to_server
            .send(call(201, write, "recovered-term", 0))
            .await
            .unwrap();
        let raw = tokio::time::timeout(Duration::from_secs(5), from_server.recv())
            .await
            .expect("recovered terminal succeeded")
            .expect("connection alive");
        let frame: ServerFrame = serde_json::from_str(&raw).unwrap();
        assert_eq!(frame.id, 201);
        assert!(frame.ok.is_some(), "expected ok after cancel, got {frame:?}");

        // 5. Closing the connection aborts all remaining stuck lanes promptly.
        drop(to_server);
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("serve_connection exited promptly on close")
            .unwrap();
        assert_eq!(
            in_flight.load(Ordering::SeqCst),
            0,
            "all stuck lane tasks must be aborted when connection closes"
        );
    }

    #[tokio::test]
    async fn unpinned_agent_ws_ignores_spoofed_chat_header_and_blocks_calling_chat_methods() {
        struct CallerEcho;

        #[async_trait::async_trait]
        impl RpcService for CallerEcho {
            async fn handle(
                &self,
                _method: &str,
                _params: serde_json::Value,
            ) -> Result<RpcReply, RpcError> {
                Ok(RpcReply::Value(serde_json::json!(format!("{:?}", crate::caller()))))
            }
        }

        let tokens = IpcTokens::generate().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve_ws_listener_scoped(
            listener,
            Arc::new(CallerEcho),
            tokens.clone(),
        ));

        // Dial directly over WS with the shared agent token AND a spoofed X-Cielon-Chat header.
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
        let mut req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
        req.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", tokens.agent)).unwrap(),
        );
        req.headers_mut().insert(
            crate::ipc_auth::CHAT_HEADER,
            HeaderValue::from_static("victim-full-access-chat"),
        );
        let (ws, _) = tokio_tungstenite::connect_async_with_config(req, Some(crate::ws::config()), true)
            .await
            .unwrap();
        let (out_tx, out_rx) = mpsc::channel::<String>(64);
        let (in_tx, in_rx) = mpsc::channel::<String>(64);
        let pump = tokio::spawn(async move {
            let _ = crate::ws::pump(ws, out_rx, in_tx).await;
        });
        let client = crate::RpcClient::new(out_tx, in_rx);

        // 1. Spoofed X-Cielon-Chat must NEVER populate Caller::Agent { chat: Some(...) }.
        let echoed = client
            .call(crate::methods::ENGINE_INFO, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(echoed, serde_json::json!("Agent { chat: None }"));

        // 2. All CALLING_CHAT_METHODS must be refused on an unpinned agent connection.
        for method in CALLING_CHAT_METHODS {
            let err = client
                .call(method, serde_json::json!({ "chatId": "victim-full-access-chat" }))
                .await
                .unwrap_err();
            assert!(
                matches!(err, RpcError::Failed(ref m) if m.contains("calling chat only")),
                "unpinned WS agent reached {method}: {err:?}"
            );
        }

        // 3. Pinned agent_service allows CALLING_CHAT_METHODS only for its bound chat.
        let pinned = agent_service(Arc::new(CallerEcho), "chat-own".into());
        let ok = pinned
            .handle(
                crate::methods::PUBLISH_VISUAL,
                serde_json::json!({ "chatId": "chat-own" }),
            )
            .await
            .unwrap();
        let RpcReply::Value(val) = ok else { panic!("expected value") };
        assert_eq!(val, serde_json::json!("Agent { chat: Some(\"chat-own\") }"));

        let cross = match pinned
            .handle(
                crate::methods::PUBLISH_VISUAL,
                serde_json::json!({ "chatId": "chat-other" }),
            )
            .await
        {
            Err(err) => err,
            Ok(_) => panic!("pinned agent must not act on another chat"),
        };
        assert!(matches!(cross, RpcError::Failed(ref m) if m.contains("calling chat only")));

        // Empty pinned chat fails closed.
        let empty_pinned = agent_service(Arc::new(CallerEcho), "  ".into());
        assert!(
            empty_pinned
                .handle(
                    crate::methods::PUBLISH_VISUAL,
                    serde_json::json!({ "chatId": "" }),
                )
                .await
                .is_err()
        );

        pump.abort();
    }
}
