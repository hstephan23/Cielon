//! A directed link has a fixed seeded latency. Faults are consumed by matching
//! frames, so an intervening probe can't accidentally eat a lost commit ACK.
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cielon_sync::{
    BinConnector, BinPipe, CheckpointFetcher, Entropy, RegistryTransport, SyncError, TextConnector,
    TextPipe, chat_client::ChatTransport, chat_frames::frame_type as ft, socket::CloseInfo,
};
use futures::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::edge::SimEdge;
use crate::rng::SimEntropy;

pub const CHAT: &str = "@chat";
pub const REGISTRY: &str = "@registry";
pub const DEVICE: &str = "@device";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Drop,
    Duplicate,
    /// Swap this frame and the next frame on the same connection.
    Reorder,
    DropAck,
    Http(u16),
}

#[derive(Default)]
struct Link {
    partition: bool,
    faults: VecDeque<Fault>,
    interrupt_transfer: bool,
    interrupted: usize,
    delivered: usize,
    dropped: usize,
}

#[derive(Clone)]
pub struct SimNetwork {
    pub edge: SimEdge,
    seed: u64,
    links: Arc<Mutex<BTreeMap<(String, String), Link>>>,
}

impl SimNetwork {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            edge: SimEdge::default(),
            links: Default::default(),
        }
    }

    pub fn endpoint(&self, id: &str) -> Arc<Endpoint> {
        Arc::new(Endpoint {
            id: id.into(),
            net: self.clone(),
        })
    }

    fn link<T>(&self, from: &str, to: &str, f: impl FnOnce(&mut Link) -> T) -> T {
        f(self
            .links
            .lock()
            .unwrap()
            .entry((from.into(), to.into()))
            .or_default())
    }

    pub fn partition(&self, from: &str, to: &str) {
        self.link(from, to, |l| l.partition = true);
    }

    /// End the socket after a partial SYNC_DATA window reaches the client.
    pub fn cut_transfer(&self, node: &str) {
        self.link(CHAT, node, |l| l.interrupt_transfer = true);
    }

    pub fn interrupted(&self, node: &str) -> usize {
        self.link(CHAT, node, |l| l.interrupted)
    }

    pub fn heal_all(&self) {
        for link in self.links.lock().unwrap().values_mut() {
            link.partition = false;
            link.interrupt_transfer = false;
            link.faults.clear();
        }
    }

    pub fn inject(&self, from: &str, to: &str, fault: Fault) {
        self.link(from, to, |l| l.faults.push_back(fault));
    }

    pub fn counts(&self, from: &str, to: &str) -> (usize, usize) {
        self.link(from, to, |l| (l.delivered, l.dropped))
    }

    pub fn close(&self, node: &str, code: u16) {
        self.edge.chat.lock().unwrap().peers.close(node, code);
        self.edge.registry.lock().unwrap().peers.close(node, code);
    }

    pub fn latency(&self, from: &str, to: &str) -> Duration {
        let key = from
            .bytes()
            .chain([0])
            .chain(to.bytes())
            .fold(self.seed, |h, b| {
                h.wrapping_mul(257).wrapping_add(u64::from(b))
            });
        Duration::from_millis(1 + SimEntropy::new(key).u64() % 7)
    }

    fn fault(&self, from: &str, to: &str, ack: bool, http: bool) -> Option<Fault> {
        self.link(from, to, |l| {
            let fault = if l.partition {
                Some(Fault::Drop)
            } else {
                let at = l.faults.iter().position(|fault| match fault {
                    Fault::DropAck => ack,
                    Fault::Http(_) => http,
                    _ => true,
                });
                at.and_then(|i| l.faults.remove(i))
            };
            if matches!(fault, Some(Fault::Drop | Fault::DropAck)) {
                l.dropped += 1;
            } else {
                l.delivered += 1;
            }
            fault
        })
    }

    pub(crate) async fn forward<T: Clone>(
        &self,
        from: &str,
        to: &str,
        mut rx: mpsc::Receiver<T>,
        is_ack: fn(&T) -> bool,
        mut deliver: impl FnMut(T) -> bool,
    ) {
        let mut held = None;
        let delay = self.latency(from, to);
        while let Some(frame) = rx.recv().await {
            tokio::time::sleep(delay).await;
            match self.fault(from, to, is_ack(&frame), false) {
                Some(Fault::Drop | Fault::DropAck) => continue,
                Some(Fault::Reorder) if held.is_none() => {
                    held = Some(frame);
                    continue;
                }
                Some(Fault::Duplicate) if !deliver(frame.clone()) => return,
                _ => {}
            }
            if !deliver(frame) || held.take().is_some_and(|f| !deliver(f)) {
                return;
            }
        }
    }
}

pub(crate) struct Peer<T> {
    tx: mpsc::Sender<T>,
    close: oneshot::Sender<u16>,
    pub ready: bool,
}

pub(crate) struct Peers<T>(BTreeMap<String, Peer<T>>);

impl<T> Default for Peers<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: Clone> Peers<T> {
    pub fn close(&mut self, id: &str, code: u16) {
        if let Some(peer) = self.0.remove(id) {
            let _ = peer.close.send(code);
        }
    }
    pub fn evict(&mut self) {
        for (_, peer) in std::mem::take(&mut self.0) {
            let _ = peer.close.send(1006);
        }
    }
    pub fn ready(&mut self, id: &str) {
        if let Some(peer) = self.0.get_mut(id) {
            peer.ready = true;
        }
    }
    pub fn send(&self, id: &str, frame: T) {
        if let Some(peer) = self.0.get(id) {
            let _ = peer.tx.try_send(frame);
        }
    }
    pub fn broadcast(&self, skip: Option<&str>, frame: T) {
        for (id, peer) in &self.0 {
            if peer.ready && Some(id.as_str()) != skip {
                let _ = peer.tx.try_send(frame.clone());
            }
        }
    }
}

pub(crate) trait Room: Send + 'static {
    type Frame: Clone + Send + 'static;
    const ADDR: &'static str;
    fn peers(&mut self) -> &mut Peers<Self::Frame>;
    fn receive(&mut self, id: &str, frame: Self::Frame);
    fn partial_transfer(_frame: &Self::Frame) -> bool {
        false
    }
    fn is_ack(frame: &Self::Frame) -> bool;
}

#[derive(Clone)]
pub struct Endpoint {
    id: String,
    net: SimNetwork,
}

struct Pipe<T> {
    tx: mpsc::Sender<T>,
    rx: mpsc::Receiver<T>,
    close_rx: oneshot::Receiver<CloseInfo>,
}

impl Endpoint {
    fn open<R: Room>(&self, room: Arc<Mutex<R>>) -> Pipe<R::Frame> {
        let (tx, up) = mpsc::channel(256);
        let (down, rx) = mpsc::channel(256);
        let (send, recv) = mpsc::channel(1024);
        let (close, cut) = oneshot::channel();
        let (notify, close_rx) = oneshot::channel();
        let id = self.id.clone();
        let net = self.net.clone();
        {
            let mut room = room.lock().unwrap();
            room.peers().close(&id, 4409);
            room.peers().0.insert(
                id.clone(),
                Peer {
                    tx: send,
                    close,
                    ready: false,
                },
            );
        }
        tokio::spawn(async move {
            tokio::select! {
                biased;
                code = cut => {
                    let _ = notify.send(CloseInfo { code: code.unwrap_or(1006), reason: "simulation".into() });
                }
                _ = down.closed() => {}
                _ = net.forward(&id, R::ADDR, up, |_| false, |frame| {
                    room.lock().unwrap().receive(&id, frame);
                    true
                }) => {}
                _ = net.forward(R::ADDR, &id, recv, R::is_ack, |frame| {
                    let cut = R::partial_transfer(&frame) && net.link(CHAT, &id, |l| {
                        let cut = std::mem::take(&mut l.interrupt_transfer);
                        l.interrupted += usize::from(cut);
                        cut
                    });
                    down.try_send(frame).is_ok() && !cut
                }) => {}
            }
        });
        Pipe { tx, rx, close_rx }
    }

    async fn http_leg(&self, from: &str, to: &str, ack: bool) -> Result<(), SyncError> {
        tokio::time::sleep(self.net.latency(from, to)).await;
        match self.net.fault(from, to, ack, true) {
            Some(Fault::Http(status @ (429 | 503))) => Err(SyncError::Throttled {
                message: format!("http {status}"),
                retry_after: Some(Duration::from_secs(1)),
            }),
            Some(Fault::Http(status)) => Err(SyncError::Protocol(format!("http {status}"))),
            Some(Fault::Drop | Fault::DropAck) => {
                Err(SyncError::WebSocket("connection lost".into()))
            }
            _ => Ok(()),
        }
    }

    fn http<T: Send + 'static>(
        &self,
        addr: &'static str,
        ack: bool,
        request: impl FnOnce(&SimEdge, &str) -> Result<T, SyncError> + Send + 'static,
    ) -> BoxFuture<'static, Result<T, SyncError>> {
        let endpoint = self.clone();
        Box::pin(async move {
            endpoint.http_leg(&endpoint.id, addr, false).await?;
            let reply = request(&endpoint.net.edge, &endpoint.id)?;
            endpoint.http_leg(addr, &endpoint.id, ack).await?;
            Ok(reply)
        })
    }
}

impl BinConnector for Endpoint {
    fn connect(&self) -> BoxFuture<'static, Result<BinPipe, SyncError>> {
        let endpoint = self.clone();
        Box::pin(async move {
            let pipe = endpoint.open(endpoint.net.edge.chat.clone());
            Ok(BinPipe {
                tx: pipe.tx,
                rx: pipe.rx,
                close_rx: Some(pipe.close_rx),
            })
        })
    }
}

impl TextConnector for Endpoint {
    fn connect(&self) -> BoxFuture<'static, Result<TextPipe, SyncError>> {
        let endpoint = self.clone();
        Box::pin(async move {
            let pipe = endpoint.open(endpoint.net.edge.registry.clone());
            Ok(TextPipe {
                tx: pipe.tx,
                rx: pipe.rx,
            })
        })
    }
}

impl CheckpointFetcher for Endpoint {
    fn fetch(&self) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        self.http(CHAT, false, |edge, _| {
            let reply = edge.chat.lock().unwrap().range(None, None);
            if reply.status == 200 {
                Ok(reply.bytes)
            } else {
                Err(SyncError::Protocol(format!("checkpoint {}", reply.status)))
            }
        })
    }
}

impl ChatTransport for Endpoint {
    fn fetch_rows(&self, after: u64) -> BoxFuture<'static, Result<Vec<u8>, SyncError>> {
        self.http(CHAT, false, move |edge, _| {
            let room = edge.chat.lock().unwrap();
            let mut body = Vec::new();
            for frame in std::iter::once(room.state()).chain(room.rows(after, None)) {
                body.extend_from_slice(&(frame.len() as u32).to_le_bytes());
                body.extend(frame);
            }
            Ok(body)
        })
    }

    fn push(&self, batch: String, bytes: Vec<u8>) -> BoxFuture<'static, Result<String, SyncError>> {
        self.http(CHAT, true, move |edge, id| {
            let mut room = edge.chat.lock().unwrap();
            let (kind, header) = room.push(id, &batch, bytes, false);
            if kind == ft::ERROR {
                return Err(SyncError::Refused(header.to_string()));
            }
            Ok(header.to_string())
        })
    }
}

impl RegistryTransport for Endpoint {
    fn fetch(&self, since: u64) -> BoxFuture<'static, Result<String, SyncError>> {
        self.http(REGISTRY, false, move |edge, _| {
            Ok(edge.registry.lock().unwrap().state(Some(since)).to_string())
        })
    }

    fn push(&self, body: String) -> BoxFuture<'static, Result<String, SyncError>> {
        self.http(REGISTRY, true, move |edge, _| {
            let frame: Value =
                serde_json::from_str(&body).map_err(|e| SyncError::Protocol(e.to_string()))?;
            let mut reply = edge.registry.lock().unwrap().push(&frame);
            if reply["t"] == "error" {
                reply["error"] = json!(reply["code"]);
                return Err(SyncError::Refused(reply.to_string()));
            }
            Ok(reply.to_string())
        })
    }
}
