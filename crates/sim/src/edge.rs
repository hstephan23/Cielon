//! In-memory counterparts of the Edge rooms. Only socket membership and
//! presence disappear on eviction. Rows, queued transfers and floors survive.
use cielon_doc::{OpKind, RegistryRow, RowOp, apply_op};
use cielon_rpc::{DeviceLink, decode_device_frame};
use cielon_sync::{
    chat_frames::{self as wire, frame_type as ft},
    socket::{Connection, ProgressIo},
};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::Role},
};

use crate::network::{CHAT, DEVICE, Peers, REGISTRY, Room, SimNetwork};

#[derive(Clone, Default)]
pub struct SimEdge {
    pub chat: Arc<Mutex<SimChatRoom>>,
    pub registry: Arc<Mutex<SimRegistryRoom>>,
}

struct Row {
    device: String,
    batch: String,
    bytes: Vec<u8>,
}

impl Row {
    fn frame(&self, seq: u64) -> Vec<u8> {
        wire::encode(
            ft::ROW,
            &json!({"seq":seq,"device":self.device,"batchId":self.batch}),
            &self.bytes,
        )
    }
    fn queued(&self) -> Vec<u8> {
        wire::encode(
            ft::RELAY,
            &json!({"queued":true,"device":self.device,"batchId":self.batch}),
            &self.bytes,
        )
    }
}

#[derive(Default)]
pub struct SimChatRoom {
    pub(crate) peers: Peers<Vec<u8>>,
    pub head_seq: u64,
    pub seq_floor: u64,
    pub duplicates: usize,
    pub sync_frames: usize,
    rows: BTreeMap<u64, Row>,
    queue: Vec<Row>,
    checkpoint: Vec<u8>,
    frontier: Vec<u8>,
    revision: u64,
    replaced: bool,
    dirty: bool,
}

pub struct CheckpointResponse {
    pub status: u16,
    pub etag: String,
    pub bytes: Vec<u8>,
}

impl SimChatRoom {
    pub fn evict(&mut self) {
        self.peers.evict();
    }

    pub fn queue_len(&self) -> usize {
        self.queue.len()
    }

    pub fn checkpoint(&mut self, seq: u64, bytes: Vec<u8>, frontier: Vec<u8>) -> bool {
        if seq < self.seq_floor || seq > self.head_seq || bytes.is_empty() {
            return false;
        }
        self.replaced = self.revision != 0 && seq == self.seq_floor;
        self.revision += 1;
        self.seq_floor = seq;
        self.checkpoint = bytes;
        self.frontier = frontier;
        self.rows.retain(|&n, _| n > seq);
        self.dirty = false;
        true
    }

    pub fn range(&self, start: Option<usize>, if_range: Option<&str>) -> CheckpointResponse {
        let size = self.checkpoint.len();
        let etag = format!("\"{}-{}-{size}\"", self.seq_floor, self.revision);
        let allowed = if_range.map_or(!self.replaced, |tag| tag == etag);
        let (status, bytes) = match start.filter(|_| allowed) {
            _ if size == 0 => (404, vec![]),
            Some(i) if i >= size => (416, vec![]),
            Some(i) => (206, self.checkpoint[i..].to_vec()),
            None => (200, self.checkpoint.clone()),
        };
        CheckpointResponse {
            status,
            etag,
            bytes,
        }
    }

    pub(crate) fn state(&self) -> Vec<u8> {
        wire::encode(
            ft::STATE,
            &json!({
                "headSeq": self.head_seq, "seqFloor": self.seq_floor,
                "checkpointSeq": self.seq_floor, "checkpointSize": self.checkpoint.len(),
                "rowCount": self.rows.len(), "rowBytes": self.rows.values().map(|r|r.bytes.len()).sum::<usize>(),
                "relay":1, "relayDirty":u8::from(self.dirty)
            }),
            &self.frontier,
        )
    }

    pub(crate) fn rows(&self, after: u64, exclude: Option<&str>) -> Vec<Vec<u8>> {
        let mut frames: Vec<_> = self
            .rows
            .iter()
            .filter(|(seq, r)| **seq > after && Some(r.device.as_str()) != exclude)
            .map(|(seq, r)| r.frame(*seq))
            .collect();
        frames.push(wire::encode(
            ft::ROWS_DONE,
            &json!({"headSeq":self.head_seq}),
            &[],
        ));
        frames
    }

    pub(crate) fn push(
        &mut self,
        id: &str,
        batch: &str,
        bytes: Vec<u8>,
        queue: bool,
    ) -> (u8, Value) {
        if bytes.is_empty() || bytes.len() > 1 << 20 || batch.is_empty() {
            return (
                ft::ERROR,
                json!({"code":"bad_push","message":"invalid row","batchId":batch}),
            );
        }
        let row = Row {
            device: id.into(),
            batch: batch.into(),
            bytes,
        };
        if queue {
            let dup = self.queue.iter().any(|r| r.batch == batch);
            if !dup {
                self.peers.broadcast(Some(id), row.queued());
                self.queue.push(row);
                self.dirty = true;
            }
            return (ft::QUEUED, json!({"batchId":batch,"dup":dup}));
        }
        let prior = self
            .rows
            .iter()
            .rev()
            .take(4096)
            .find(|(_, r)| r.batch == batch);
        let (seq, dup) = if let Some((&seq, _)) = prior {
            self.duplicates += 1;
            (seq, true)
        } else {
            self.head_seq += 1;
            self.peers.broadcast(Some(id), row.frame(self.head_seq));
            self.rows.insert(self.head_seq, row);
            (self.head_seq, false)
        };
        (ft::ACK, json!({"batchId":batch,"seq":seq,"dup":dup}))
    }
}

impl Room for SimChatRoom {
    type Frame = Vec<u8>;
    const ADDR: &'static str = CHAT;
    fn peers(&mut self) -> &mut Peers<Self::Frame> {
        &mut self.peers
    }
    fn partial_transfer(frame: &Self::Frame) -> bool {
        frame.first() == Some(&ft::SYNC_DATA)
            && wire::decode(frame).is_some_and(|f| {
                f.header["offset"] == 0
                    && f.header["total"].as_u64().unwrap_or(0) > f.payload.len() as u64
            })
    }
    fn is_ack(frame: &Self::Frame) -> bool {
        matches!(frame.first(), Some(&ft::ACK | &ft::QUEUED))
    }
    fn receive(&mut self, id: &str, bytes: Vec<u8>) {
        let Some(frame) = wire::decode(&bytes) else {
            self.peers.close(id, 1006);
            return;
        };
        let mut h = frame.header;
        match frame.kind {
            ft::HELLO => {
                self.peers.ready(id);
                self.peers.send(id, self.state());
            }
            ft::ROWS_REQ => {
                let exclude = (h["excludeOwn"] == true).then_some(id);
                for row in self.rows(h["after"].as_u64().unwrap_or_default(), exclude) {
                    self.peers.send(id, row);
                }
            }
            ft::PUSH | ft::ENQUEUE => {
                let (kind, header) = self.push(
                    id,
                    h["batchId"].as_str().unwrap_or_default(),
                    frame.payload,
                    frame.kind == ft::ENQUEUE,
                );
                self.peers.send(id, wire::encode(kind, &header, &[]));
            }
            ft::QUEUE_REQ => {
                for row in &self.queue {
                    self.peers.send(id, row.queued());
                }
                self.peers.send(
                    id,
                    wire::encode(ft::QUEUE_DONE, &json!({"count":self.queue.len()}), &[]),
                );
            }
            ft::DELIVERED => {
                if let Some(ids) = h["batchIds"].as_array() {
                    self.queue.retain(|r| !ids.iter().any(|b| b == &r.batch));
                }
            }
            ft::PROBE => self.peers.send(
                id,
                wire::encode(ft::PROBE_OK, &json!({"headSeq":self.head_seq}), &[]),
            ),
            ft::ANNOUNCE | ft::RELAY | ft::SYNC_REQ | ft::SYNC_DATA | ft::PRESENCE => {
                let to = h.as_object_mut().unwrap().remove("to");
                h["device"] = json!(id);
                self.dirty |= frame.kind == ft::RELAY;
                let msg = wire::encode(frame.kind, &h, &frame.payload);
                if matches!(frame.kind, ft::SYNC_REQ | ft::SYNC_DATA) {
                    self.sync_frames += usize::from(frame.kind == ft::SYNC_DATA);
                    if let Some(Value::String(to)) = to {
                        self.peers.send(&to, msg);
                    }
                } else {
                    self.peers.broadcast(Some(id), msg);
                }
            }
            _ => {}
        }
    }
}

pub const RETENTION_MS: i64 = 30 * 86_400_000;

#[derive(Default)]
pub struct SimRegistryRoom {
    pub(crate) peers: Peers<String>,
    pub seq: u64,
    pub gc_floor: u64,
    pub rows: BTreeMap<(String, String), RegistryRow>,
    pub refusals: usize,
    presence: BTreeMap<String, i64>,
    refused: Option<(String, bool, bool)>,
}

impl SimRegistryRoom {
    pub fn evict(&mut self) {
        self.peers.evict();
        self.presence.clear();
    }

    pub fn reset(&mut self) {
        self.evict();
        self.rows.clear();
        self.seq = 0;
        self.gc_floor = 0;
    }

    pub fn compact(&mut self, now_ms: i64) {
        let horizon = format!("{:013}-", now_ms - RETENTION_MS);
        self.rows.retain(|_, row| {
            let purge = row.deleted && row.del_hlc.as_ref().is_some_and(|hlc| hlc < &horizon);
            if purge {
                self.gc_floor = self.gc_floor.max(row.seq);
            }
            !purge
        });
    }

    pub fn refuse_create(&mut self, id: Option<&str>, named: bool, permanent: bool) {
        self.refused = id.map(|s| (s.to_owned(), named, permanent));
    }

    pub(crate) fn state(&self, cursor: Option<u64>) -> Value {
        let full = cursor.is_none_or(|c| c < self.gc_floor || c > self.seq);
        let rows: Vec<_> = self
            .rows
            .values()
            .filter(|r| full || r.seq > cursor.unwrap_or_default())
            .collect();
        json!({"t":"state","seq":self.seq,"full":full,"gcFloor":self.gc_floor,"rows":rows,"presence":self.presence})
    }

    pub(crate) fn push(&mut self, frame: &Value) -> Value {
        let batch = &frame["batch"];
        let Ok(ops) = serde_json::from_value::<Vec<RowOp>>(frame["ops"].clone()) else {
            return json!({"t":"error","code":"bad_frame","message":"invalid ops"});
        };
        if let Some((id, named, permanent)) = &self.refused
            && ops.iter().any(|op| op.op == OpKind::Upsert && &op.id == id)
        {
            self.refusals += 1;
            let mut error = json!({"t":"error","code":"invalid_op","message":"unknown field"});
            if *named {
                error["batch"] = batch.clone();
                error["permanent"] = json!(permanent);
            }
            return error;
        }
        let mut touched = BTreeMap::new();
        let mut applied = 0;
        for op in ops {
            let key = (op.kind.clone(), op.id.clone());
            if let (Some(mut row), true) = apply_op(self.rows.get(&key), &op) {
                row.seq = self.seq + 1;
                self.rows.insert(key.clone(), row.clone());
                touched.insert(key, row);
                applied += 1;
            }
        }
        if applied > 0 {
            self.seq += 1;
            let rows: Vec<_> = touched.into_values().collect();
            self.peers.broadcast(
                None,
                json!({"t":"rows","seq":self.seq,"rows":rows}).to_string(),
            );
        }
        json!({"t":"ack","seq":self.seq,"batch":batch,"applied":applied})
    }
}

impl Room for SimRegistryRoom {
    type Frame = String;
    const ADDR: &'static str = REGISTRY;
    fn peers(&mut self) -> &mut Peers<String> {
        &mut self.peers
    }
    fn is_ack(frame: &String) -> bool {
        serde_json::from_str::<Value>(frame).is_ok_and(|f| f["t"] == "ack")
    }
    fn receive(&mut self, id: &str, text: String) {
        if text == "ping" {
            self.peers.send(id, "pong".into());
            return;
        }
        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
            self.peers.close(id, 1006);
            return;
        };
        let reply = match frame["t"].as_str() {
            Some("hello") => {
                self.peers.ready(id);
                self.state(frame["cursor"].as_u64())
            }
            Some("probe") => json!({"t":"probe-ok","seq":self.seq}),
            Some("push") => self.push(&frame),
            Some("presence") => {
                let at = frame["at"].as_i64().unwrap_or_default();
                self.presence.insert(id.into(), at);
                self.peers.broadcast(
                    Some(id),
                    json!({"t":"presence","at":at,"device":id}).to_string(),
                );
                return;
            }
            _ => json!({"t":"error","code":"bad_frame","message":"unknown frame"}),
        };
        self.peers.send(id, reply.to_string());
    }
}

/// Relay pongs continue independently of host availability.
#[derive(Default)]
pub struct SimRelay {
    pub zombie: AtomicBool,
    pub pongs: AtomicUsize,
    pub echoes: AtomicUsize,
    pub cancels: AtomicUsize,
}

pub struct SimDeviceLink {
    pub link: DeviceLink,
    pub relay: Arc<SimRelay>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for SimDeviceLink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl SimDeviceLink {
    pub async fn dial(net: SimNetwork, id: &str, zombie: bool) -> Self {
        let (client, server) = tokio::io::duplex(4096);
        let (client, progress) = ProgressIo::new(client);
        let socket = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let link = DeviceLink::from_socket(Connection { socket, progress });
        let relay = Arc::new(SimRelay::default());
        relay.zombie.store(zombie, Ordering::Relaxed);
        let state = relay.clone();
        let id = id.to_owned();
        let task = tokio::spawn(async move {
            let ws = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
            let (mut sink, mut stream) = ws.split();
            let (tx, up) = mpsc::channel(32);
            let (response, down) = mpsc::channel(32);
            let (send, mut rx) = mpsc::channel(32);
            let read = async {
                while let Some(Ok(frame)) = stream.next().await {
                    if tx.send(frame).await.is_err() {
                        break;
                    }
                }
            };
            let write = async {
                while let Some(frame) = rx.recv().await {
                    if sink.send(frame).await.is_err() {
                        break;
                    }
                }
            };
            let receive = |frame| {
                match frame {
                    Message::Text(t) if t == "ping" => {
                        state.pongs.fetch_add(1, Ordering::Relaxed);
                        return response.try_send(Message::Text("pong".into())).is_ok();
                    }
                    Message::Binary(bytes) => {
                        if let Ok((h, payload)) = decode_device_frame(&bytes) {
                            if h.k == "echo" {
                                state.echoes.fetch_add(1, Ordering::Relaxed);
                                if !state.zombie.load(Ordering::Relaxed) {
                                    return response.try_send(Message::Binary(bytes)).is_ok();
                                }
                            } else if serde_json::from_slice::<Value>(&payload)
                                .is_ok_and(|v| v["cancel"] == true)
                            {
                                state.cancels.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    _ => {}
                }
                true
            };
            tokio::select! {
                _ = read => {}
                _ = write => {}
                _ = net.forward(&id, DEVICE, up, |_| false, receive) => {}
                _ = net.forward(DEVICE, &id, down, |_| false, |f| send.try_send(f).is_ok()) => {}
            }
        });
        Self { link, relay, task }
    }
}
