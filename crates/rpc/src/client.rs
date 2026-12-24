use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{mpsc, oneshot};

use crate::{ClientFrame, RpcError, ServerFrame};

const STREAM_QUEUE_CAP: usize = 256;

enum Pending {
    Call(oneshot::Sender<Result<serde_json::Value, RpcError>>),
    Stream(mpsc::Sender<serde_json::Value>),
    CheckedStream {
        items: mpsc::Sender<serde_json::Value>,
        ready: Option<oneshot::Sender<Result<(), RpcError>>>,
    },
}

struct Shared {
    pending: Mutex<HashMap<u64, Pending>>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct RpcClient {
    out: mpsc::Sender<String>,
    shared: Arc<Shared>,
    next_id: AtomicU64,
    reader: tokio::task::JoinHandle<()>,
    closed: tokio::sync::watch::Receiver<bool>,
    close_reason: Arc<std::sync::OnceLock<String>>,
}

pub struct RpcSubscription {
    id: u64,
    items: mpsc::Receiver<serde_json::Value>,
    out: mpsc::Sender<String>,
    shared: Arc<Shared>,
}

impl RpcSubscription {
    pub async fn recv(&mut self) -> Option<serde_json::Value> {
        self.items.recv().await
    }
}

impl Drop for RpcSubscription {
    fn drop(&mut self) {
        if self.shared.lock().remove(&self.id).is_none() {
            return;
        }
        send_cancel_nonblocking(&self.out, self.id);
    }
}

fn send_cancel_nonblocking(out: &mpsc::Sender<String>, id: u64) {
    let Ok(frame) = serde_json::to_string(&ClientFrame {
        id,
        method: None,
        params: serde_json::Value::Null,
        cancel: true,
    }) else {
        return;
    };
    match out.try_send(frame) {
        Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
        Err(mpsc::error::TrySendError::Full(frame)) => {
            let out = out.clone();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let _ = out.send(frame).await;
                });
            }
        }
    }
}

// The reader removes completed calls before waking the waiter. An entry
// still present on drop belongs to a cancelled (possibly unsent) request.
struct CallGuard<'a> {
    client: &'a RpcClient,
    id: u64,
    sent: bool,
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if self.client.shared.lock().remove(&self.id).is_some() && self.sent {
            send_cancel_nonblocking(&self.client.out, self.id);
        }
    }
}

impl RpcClient {
    pub fn new(out: mpsc::Sender<String>, mut inbound: mpsc::Receiver<String>) -> Self {
        let shared = Arc::new(Shared {
            pending: Mutex::new(HashMap::new()),
        });
        let reader_shared = shared.clone();
        let reader_out = out.clone();
        let (closed_tx, closed) = tokio::sync::watch::channel(false);
        let reader = tokio::spawn(async move {
            while let Some(payload) = inbound.recv().await {
                for line in payload.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let frame: ServerFrame = match serde_json::from_str(line) {
                        Ok(frame) => frame,
                        Err(err) => {
                            tracing::warn!(error = %err, "rpc: dropping malformed server frame");
                            continue;
                        }
                    };
                    route_frame(&reader_shared, &reader_out, frame);
                }
            }
            let drained: Vec<Pending> = {
                let mut pending = reader_shared.lock();
                pending.drain().map(|(_, p)| p).collect()
            };
            for entry in drained {
                match entry {
                    Pending::Call(tx) => {
                        let _ = tx.send(Err(RpcError::Closed));
                    }
                    Pending::CheckedStream {
                        ready: Some(ready), ..
                    } => {
                        let _ = ready.send(Err(RpcError::Closed));
                    }
                    Pending::Stream(_) | Pending::CheckedStream { ready: None, .. } => {}
                }
            }
            let _ = closed_tx.send(true);
        });
        Self {
            out,
            shared,
            next_id: AtomicU64::new(1),
            reader,
            closed,
            close_reason: Arc::default(),
        }
    }

    pub fn outstanding(&self) -> usize {
        self.shared.lock().len()
    }

    pub fn close_reason(&self) -> Option<String> {
        self.close_reason.get().cloned()
    }

    pub async fn closed(&self) {
        let mut closed = self.closed.clone();
        let _ = closed.wait_for(|closed| *closed).await;
    }

    pub async fn call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.shared.lock().insert(id, Pending::Call(tx));
        let mut guard = CallGuard {
            client: self,
            id,
            sent: false,
        };
        self.send(ClientFrame {
            id,
            method: Some(method.into()),
            params,
            cancel: false,
        })
        .await?;
        guard.sent = true;
        rx.await.map_err(|_| RpcError::Closed)?
    }

    pub async fn call_as<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T, RpcError> {
        let value = self.call(method, params).await?;
        serde_json::from_value(value).map_err(|e| RpcError::BadParams(e.to_string()))
    }

    pub async fn subscribe(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<mpsc::Receiver<serde_json::Value>, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(STREAM_QUEUE_CAP);
        self.shared.lock().insert(id, Pending::Stream(tx));
        self.send(ClientFrame {
            id,
            method: Some(method.into()),
            params,
            cancel: false,
        })
        .await
        .inspect_err(|_| {
            self.shared.lock().remove(&id);
        })?;
        Ok(rx)
    }

    pub async fn subscribe_scoped(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcSubscription, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel(STREAM_QUEUE_CAP);
        self.shared.lock().insert(id, Pending::Stream(tx));
        let subscription = RpcSubscription {
            id,
            items: rx,
            out: self.out.clone(),
            shared: self.shared.clone(),
        };
        self.send(ClientFrame {
            id,
            method: Some(method.into()),
            params,
            cancel: false,
        })
        .await?;
        Ok(subscription)
    }

    pub async fn subscribe_checked(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<RpcSubscription, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (items_tx, items_rx) = mpsc::channel(STREAM_QUEUE_CAP);
        let (ready_tx, ready_rx) = oneshot::channel();
        self.shared.lock().insert(
            id,
            Pending::CheckedStream {
                items: items_tx,
                ready: Some(ready_tx),
            },
        );
        let subscription = RpcSubscription {
            id,
            items: items_rx,
            out: self.out.clone(),
            shared: self.shared.clone(),
        };
        self.send(ClientFrame {
            id,
            method: Some(method.into()),
            params,
            cancel: false,
        })
        .await
        .inspect_err(|_| {
            self.shared.lock().remove(&id);
        })?;
        ready_rx.await.map_err(|_| RpcError::Closed)??;
        Ok(subscription)
    }

    async fn send(&self, frame: ClientFrame) -> Result<(), RpcError> {
        let json = serde_json::to_string(&frame)
            .map_err(|e| RpcError::Transport(format!("serialize frame: {e}")))?;
        self.out.send(json).await.map_err(|_| RpcError::Closed)
    }
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

fn route_frame(shared: &Arc<Shared>, out: &mpsc::Sender<String>, frame: ServerFrame) {
    let id = frame.id;
    if let Some(err) = frame.err {
        let error = wire_error(err);
        let removed = shared.lock().remove(&id);
        match removed {
            Some(Pending::Call(tx)) => {
                let _ = tx.send(Err(error));
            }
            Some(Pending::CheckedStream {
                ready: Some(ready), ..
            }) => {
                let _ = ready.send(Err(error));
            }
            Some(Pending::Stream(_)) | Some(Pending::CheckedStream { ready: None, .. }) | None => {
                tracing::debug!(id, %error, "rpc: stream ended with error");
            }
        }
        return;
    }
    if let Some(value) = frame.ok {
        let call_tx = {
            let mut pending = shared.lock();
            if matches!(pending.get(&id), Some(Pending::Call(_))) {
                match pending.remove(&id) {
                    Some(Pending::Call(tx)) => Some((Some(tx), None)),
                    _ => None,
                }
            } else if let Some(Pending::CheckedStream { ready, .. }) = pending.get_mut(&id) {
                ready.take().map(|r| (None, Some(r)))
            } else {
                None
            }
        };
        if let Some((call, ready)) = call_tx {
            if let Some(tx) = call {
                let _ = tx.send(Ok(value));
            }
            if let Some(ready) = ready {
                let _ = ready.send(Ok(()));
            }
        }
        return;
    }
    if let Some(item) = frame.item {
        enum Deliver {
            Delivered,
            Closed,
            Full,
            Missing,
        }
        let (ready, outcome, removed) = {
            let mut pending = shared.lock();
            match pending.get_mut(&id) {
                Some(Pending::Stream(tx)) => match tx.try_send(item) {
                    Ok(()) => (None, Deliver::Delivered, None),
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        (None, Deliver::Closed, pending.remove(&id))
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        (None, Deliver::Full, pending.remove(&id))
                    }
                },
                Some(Pending::CheckedStream { items, ready }) => {
                    let ready = ready.take();
                    match items.try_send(item) {
                        Ok(()) => (ready, Deliver::Delivered, None),
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            (ready, Deliver::Closed, pending.remove(&id))
                        }
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            (ready, Deliver::Full, pending.remove(&id))
                        }
                    }
                }
                _ => (None, Deliver::Missing, None),
            }
        };
        drop(removed);
        if let Some(ready) = ready {
            let _ = ready.send(Ok(()));
        }
        match outcome {
            Deliver::Delivered | Deliver::Missing => {}
            Deliver::Closed => {
                send_cancel_nonblocking(out, id);
            }
            Deliver::Full => {
                tracing::warn!(
                    id,
                    cap = STREAM_QUEUE_CAP,
                    "rpc: stream subscriber lagged (queue full); cancelling stream to prevent reader head-of-line stall"
                );
                send_cancel_nonblocking(out, id);
            }
        }
        return;
    }
    if frame.done {
        let removed = shared.lock().remove(&id);
        if let Some(Pending::CheckedStream {
            ready: Some(ready), ..
        }) = removed
        {
            let _ = ready.send(Ok(()));
        }
    }
}

fn wire_error(error: String) -> RpcError {
    if let Some(method) = error.strip_prefix("unknown method: ") {
        RpcError::UnknownMethod(method.to_owned())
    } else if let Some(code) = error.strip_prefix("capability error: ") {
        RpcError::Capability(code.to_owned())
    } else if let Some(code) = error.strip_prefix("permission denied: ") {
        RpcError::PermissionDenied(code.to_owned())
    } else {
        RpcError::Failed(error)
    }
}

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub async fn connect_ipc(
    port: u16,
    data_dir: Option<&std::path::Path>,
) -> Result<RpcClient, RpcError> {
    connect_ipc_with(port, data_dir, None, crate::ipc_auth::client_tokens(data_dir)).await
}

pub async fn connect_ipc_with_token_file(
    port: u16,
    token_file: Option<&std::path::Path>,
    data_dir: Option<&std::path::Path>,
) -> Result<RpcClient, RpcError> {
    let Some(path) = token_file else {
        return connect_ipc(port, data_dir).await;
    };
    let token = crate::ipc_auth::read_token(path).map_err(|err| {
        RpcError::Transport(format!("cannot read IPC token file {}: {err}", path.display()))
    })?;
    let Some(token) = token else {
        return Err(RpcError::Transport(format!(
            "missing or empty IPC token file {}",
            path.display()
        )));
    };
    connect_ipc_with(port, data_dir, Some(path), vec![token]).await
}

pub async fn connect_ipc_as_agent(
    port: u16,
    data_dir: Option<&std::path::Path>,
) -> Result<RpcClient, RpcError> {
    connect_ipc_with(port, data_dir, None, crate::ipc_auth::agent_client_tokens(data_dir)).await
}

async fn connect_ipc_with(
    port: u16,
    data_dir: Option<&std::path::Path>,
    token_file: Option<&std::path::Path>,
    tokens: Vec<String>,
) -> Result<RpcClient, RpcError> {
    let url = format!("ws://127.0.0.1:{port}");
    if tokens.is_empty() {
        return connect_ws(&url, None).await;
    }
    for token in &tokens {
        match dial(&url, Some(token)).await {
            Err(DialError::Unauthorized | DialError::Malformed) => continue,
            Err(DialError::Other(error)) => return Err(error),
            Ok(client) => return Ok(client),
        }
    }
    let file = token_file
        .map(|path| path.display().to_string())
        .or_else(|| data_dir.map(|dir| crate::ipc_auth::token_path(dir).display().to_string()))
        .unwrap_or_else(|| "the engine's ipc-token file".into());
    Err(RpcError::Transport(format!(
        "the engine on 127.0.0.1:{port} rejected this client's IPC token (401) — \
         it must match {file} of the running engine"
    )))
}

pub async fn connect_ws(url: &str, token: Option<&str>) -> Result<RpcClient, RpcError> {
    dial(url, token).await.map_err(|error| match error {
        DialError::Unauthorized => {
            RpcError::Transport(format!("{url} rejected the IPC token (401 Unauthorized)"))
        }
        DialError::Malformed => RpcError::Transport("malformed IPC token".into()),
        DialError::Other(error) => error,
    })
}

enum DialError {
    Unauthorized,
    Malformed,
    Other(RpcError),
}

async fn dial(url: &str, token: Option<&str>) -> Result<RpcClient, DialError> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode, header};

    let mut request = url
        .into_client_request()
        .map_err(|e| DialError::Other(RpcError::Transport(e.to_string())))?;
    if let Some(token) = token {
        let value =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| DialError::Malformed)?;
        request.headers_mut().insert(header::AUTHORIZATION, value);
    }
    if let Some(chat) = std::env::var("CIELON_CHAT_ID")
        .ok()
        .filter(|c| !c.is_empty())
        .or_else(|| std::env::var("ZERON_CHAT_ID").ok().filter(|c| !c.is_empty()))
        && let Ok(value) = HeaderValue::from_str(&chat)
    {
        request.headers_mut().insert(crate::ipc_auth::CHAT_HEADER, value);
    }
    let (ws, _) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async_with_config(request, Some(crate::ws::config()), true),
    )
    .await
    .map_err(|_| DialError::Other(RpcError::Transport(format!("timed out dialing {url}"))))?
    .map_err(|e| match e {
        tokio_tungstenite::tungstenite::Error::Http(response)
            if response.status() == StatusCode::UNAUTHORIZED =>
        {
            DialError::Unauthorized
        }
        other => DialError::Other(RpcError::Transport(other.to_string())),
    })?;
    let (out_tx, out_rx) = mpsc::channel::<String>(256);
    let (in_tx, in_rx) = mpsc::channel::<String>(256);
    let client = RpcClient::new(out_tx, in_rx);
    let close_reason = client.close_reason.clone();
    let url = url.to_owned();
    tokio::spawn(async move {
        if let Some(reason) = crate::ws::pump(ws, out_rx, in_tx).await {
            tracing::warn!(%reason, %url, "rpc: lost the connection");
            let _ = close_reason.set(reason);
        }
    });
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn timed_out_call_releases_pending_entry_and_cancels() {
        let (out, mut wire) = mpsc::channel(2);
        let (_peer, inbound) = mpsc::channel(1);
        let client = RpcClient::new(out, inbound);
        let call = client.call("slow", serde_json::Value::Null);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), call)
                .await
                .is_err()
        );
        assert_eq!(client.outstanding(), 0);
        let request: ClientFrame = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
        let cancel: ClientFrame = serde_json::from_str(&wire.try_recv().unwrap()).unwrap();
        assert!(cancel.cancel);
        assert_eq!(cancel.id, request.id);
    }
}
