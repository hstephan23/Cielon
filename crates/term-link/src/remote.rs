use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::{mpsc, watch};
use cielon_preview::mux::BoxIo;
use cielon_proto::TerminalEvent;
use cielon_rpc::{RpcError, methods};

use crate::link::{self, Link, Outgoing};

const DIRECT_ATTACH_BUDGET: Duration = Duration::from_secs(3);
const UPGRADE_RETRY_MIN: Duration = Duration::from_secs(15);
const UPGRADE_RETRY_MAX: Duration = Duration::from_secs(300);
const RELAY_QUEUE_IDLE: Duration = Duration::from_secs(60);
const ENDED_MEMORY: usize = 256;
const RELAY_WRITE_ATTEMPTS: u32 = 6;

#[async_trait]
pub trait Relay: Send + Sync + 'static {
    async fn call(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError>;
    async fn subscribe(
        &self,
        target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<BoxStream<'static, serde_json::Value>, RpcError>;
}

#[async_trait]
pub trait Direct: Send + Sync + 'static {
    async fn ready(&self, device: &str) -> bool;
    async fn open(&self, device: &str, service: &str) -> anyhow::Result<BoxIo>;
    async fn changed(&self) {
        futures::future::pending::<()>().await
    }
}

#[async_trait]
impl Direct for cielon_preview::viewer::ViewerPeers {
    async fn ready(&self, device: &str) -> bool {
        cielon_preview::viewer::ViewerPeers::ready(self, device).await
    }
    async fn open(&self, device: &str, service: &str) -> anyhow::Result<BoxIo> {
        Ok(Box::new(
            cielon_preview::viewer::ViewerPeers::open(self, device, service).await?,
        ))
    }
    async fn changed(&self) {
        cielon_preview::viewer::ViewerPeers::changed(self).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalPath {
    Relay,
    Direct,
}

#[async_trait]
impl Direct for cielon_preview::PreviewService {
    async fn ready(&self, device: &str) -> bool {
        self.peer_ready(device).await
    }
    async fn open(&self, device: &str, service: &str) -> anyhow::Result<BoxIo> {
        Ok(Box::new(self.open_peer_stream(device, service).await?))
    }
}

type Key = (String, String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Write {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

const MAX_UNACKED_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
enum PendingKind {
    Input { seq: u64, bytes: Vec<u8> },
    Resize { id: u64, after_seq: u64, cols: u16, rows: u16 },
}

#[derive(Debug, Clone)]
struct PendingWrite {
    kind: PendingKind,
    in_relay: bool,
}

#[derive(Debug, Clone)]
enum RelayItem {
    Input { seq: u64, bytes: Vec<u8> },
    Resize { id: u64, cols: u16, rows: u16 },
}

impl PendingKind {
    fn to_outgoing(&self) -> Outgoing {
        match self {
            Self::Input { seq, bytes } => Outgoing::Input {
                seq: *seq,
                bytes: bytes.clone(),
            },
            Self::Resize { cols, rows, .. } => Outgoing::Resize {
                cols: *cols,
                rows: *rows,
            },
        }
    }

    fn to_relay_item(&self) -> RelayItem {
        match self {
            Self::Input { seq, bytes } => RelayItem::Input {
                seq: *seq,
                bytes: bytes.clone(),
            },
            Self::Resize { id, cols, rows, .. } => RelayItem::Resize {
                id: *id,
                cols: *cols,
                rows: *rows,
            },
        }
    }
}

#[derive(Default)]
struct Entry {
    direct: Vec<(u64, mpsc::UnboundedSender<Outgoing>)>,
    relay: Option<mpsc::UnboundedSender<RelayItem>>,
    relay_pending: usize,
    next_input: u64,
    next_resize: u64,
    unacked: std::collections::VecDeque<PendingWrite>,
    unacked_bytes: usize,
}

impl Entry {
    fn live_direct(&mut self) -> Option<mpsc::UnboundedSender<Outgoing>> {
        self.direct.retain(|(_, tx)| !tx.is_closed());
        self.direct.first().map(|(_, tx)| tx.clone())
    }

    fn unacked_input_count(&self) -> usize {
        self.unacked
            .iter()
            .filter(|w| matches!(w.kind, PendingKind::Input { .. }))
            .count()
    }

    fn ack_input(&mut self, seq: u64) {
        while let Some(front) = self.unacked.front() {
            let confirmed = match &front.kind {
                PendingKind::Input { seq: s, .. } => *s <= seq,
                // An ordered stream that ACKed a strictly later input has already processed
                // every earlier resize.
                PendingKind::Resize { after_seq, .. } => *after_seq < seq,
            };
            if !confirmed {
                break;
            }
            if let Some(PendingWrite {
                kind: PendingKind::Input { bytes, .. },
                ..
            }) = self.unacked.pop_front()
            {
                self.unacked_bytes -= bytes.len();
            }
        }
    }

    fn ack_resize(&mut self, resize_id: u64) {
        self.unacked.retain(|w| {
            !matches!(
                w.kind,
                PendingKind::Resize { id, .. } if id <= resize_id
            )
        });
    }

    fn retire_refused(&mut self, item: &RelayItem) {
        let pos = self.unacked.iter().position(|w| match (&w.kind, item) {
            (PendingKind::Input { seq: a, .. }, RelayItem::Input { seq: b, .. }) => a == b,
            (PendingKind::Resize { id: a, .. }, RelayItem::Resize { id: b, .. }) => a == b,
            _ => false,
        });
        if let Some(pos) = pos
            && let Some(PendingWrite {
                kind: PendingKind::Input { bytes, .. },
                ..
            }) = self.unacked.remove(pos)
        {
            self.unacked_bytes -= bytes.len();
        }
    }

    fn mark_relay_failed(&mut self, item: &RelayItem) {
        for w in &mut self.unacked {
            let matched = match (&w.kind, item) {
                (PendingKind::Input { seq: a, .. }, RelayItem::Input { seq: b, .. }) => a == b,
                (PendingKind::Resize { id: a, .. }, RelayItem::Resize { id: b, .. }) => a == b,
                _ => false,
            };
            if matched {
                w.in_relay = false;
                break;
            }
        }
    }

    fn replay_direct(&self) -> Vec<Outgoing> {
        self.unacked.iter().map(|w| w.kind.to_outgoing()).collect()
    }

    fn send_batch_to_direct(&mut self, outs: &[Outgoing]) -> bool {
        while let Some(direct) = self.live_direct() {
            if outs.iter().all(|out| direct.send(out.clone()).is_ok()) {
                return true;
            }
            self.direct.remove(0);
        }
        false
    }
}

#[derive(Default)]
struct HubState {
    entries: HashMap<Key, Entry>,
    ended: std::collections::VecDeque<Key>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone)]
pub struct RemoteTerminals {
    client: Arc<str>,
    state: Arc<Mutex<HubState>>,
    pumps: Arc<AtomicU64>,
}

impl Default for RemoteTerminals {
    fn default() -> Self {
        Self {
            client: uuid::Uuid::new_v4().to_string().into(),
            state: Default::default(),
            pumps: Default::default(),
        }
    }
}

impl RemoteTerminals {
    pub fn send(
        &self,
        relay: &Arc<dyn Relay>,
        target: &str,
        terminal_id: &str,
        write: Write,
    ) -> Result<(), RpcError> {
        let key = (target.to_owned(), terminal_id.to_owned());
        let mut state = lock(&self.state);
        if state.ended.contains(&key) {
            return Err(RpcError::Failed("Terminal has exited".into()));
        }
        let entry = state.entries.entry(key.clone()).or_default();
        let had_prior_unacked = !entry.unacked.is_empty();
        let out = match write {
            Write::Input(bytes) => {
                entry.next_input += 1;
                let seq = entry.next_input;
                entry.unacked_bytes += bytes.len();
                entry.unacked.push_back(PendingWrite {
                    kind: PendingKind::Input {
                        seq,
                        bytes: bytes.clone(),
                    },
                    in_relay: false,
                });
                while entry.unacked_bytes > MAX_UNACKED_BYTES && entry.unacked_input_count() > 1 {
                    if let Some(pos) = entry
                        .unacked
                        .iter()
                        .position(|w| matches!(w.kind, PendingKind::Input { .. }))
                    {
                        if let Some(PendingWrite {
                            kind: PendingKind::Input { bytes, .. },
                            ..
                        }) = entry.unacked.remove(pos)
                        {
                            entry.unacked_bytes -= bytes.len();
                        }
                    } else {
                        break;
                    }
                }
                Outgoing::Input { seq, bytes }
            }
            Write::Resize { cols, rows } => {
                entry.next_resize += 1;
                let id = entry.next_resize;
                // Coalesce consecutive trailing resizes (with no intervening input).
                while entry
                    .unacked
                    .back()
                    .is_some_and(|w| matches!(w.kind, PendingKind::Resize { .. }))
                {
                    entry.unacked.pop_back();
                }
                entry.unacked.push_back(PendingWrite {
                    kind: PendingKind::Resize {
                        id,
                        after_seq: entry.next_input,
                        cols,
                        rows,
                    },
                    in_relay: false,
                });
                Outgoing::Resize { cols, rows }
            }
        };
        if entry.relay_pending == 0 {
            if let Some(direct) = entry.live_direct() {
                if direct.send(out).is_ok() {
                    return Ok(());
                }
                // Primary direct sender just closed: try a backup direct sender with full replay
                // before falling back to relay so no prior unacked input/resize is skipped.
                entry.direct.remove(0);
                let replay = entry.replay_direct();
                if entry.send_batch_to_direct(&replay) {
                    return Ok(());
                }
            }
        }
        let _ = had_prior_unacked;
        self.enqueue_unacked_to_relay(entry, relay, &key);
        Ok(())
    }

    fn enqueue_unacked_to_relay(&self, entry: &mut Entry, relay: &Arc<dyn Relay>, key: &Key) {
        let needs_spawn = entry.relay.as_ref().is_none_or(|tx| tx.is_closed());
        if needs_spawn {
            let (tx, rx) = mpsc::unbounded_channel();
            entry.relay = Some(tx);
            tokio::spawn(relay_writer(self.clone(), key.clone(), relay.clone(), rx));
        }
        let Some(queue) = entry.relay.as_ref() else {
            return;
        };
        for pending in &mut entry.unacked {
            if pending.in_relay {
                continue;
            }
            if queue.send(pending.kind.to_relay_item()).is_ok() {
                pending.in_relay = true;
                entry.relay_pending += 1;
            }
        }
    }

    fn ack(&self, key: &Key, seq: u64) {
        if let Some(entry) = lock(&self.state).entries.get_mut(key) {
            entry.ack_input(seq);
        }
    }

    fn replay(&self, key: &Key, relay: &Arc<dyn Relay>) {
        let mut state = lock(&self.state);
        if let Some(entry) = state.entries.get_mut(key)
            && entry.live_direct().is_none()
        {
            self.enqueue_unacked_to_relay(entry, relay, key);
        }
    }

    pub fn ended(&self, target: &str, terminal_id: &str) {
        let key = (target.to_owned(), terminal_id.to_owned());
        let mut state = lock(&self.state);
        state.entries.remove(&key);
        if !state.ended.contains(&key) {
            if state.ended.len() == ENDED_MEMORY {
                state.ended.pop_front();
            }
            state.ended.push_back(key);
        }
    }

    fn attach_writer(&self, key: &Key, pump: u64, writer: mpsc::UnboundedSender<Outgoing>) {
        let mut state = lock(&self.state);
        if state.ended.contains(key) {
            return;
        }
        let entry = state.entries.entry(key.clone()).or_default();
        if entry
            .direct
            .iter()
            .any(|(owner, tx)| *owner == pump && tx.same_channel(&writer))
        {
            return;
        }
        let was_empty = entry.live_direct().is_none();
        entry.direct.push((pump, writer));
        // Only replay onto direct when no relay writes are in-flight; otherwise let relay_writer
        // drain in exact FIFO order and hand off cleanly when relay_pending reaches 0.
        if was_empty && entry.relay_pending == 0 {
            let replay = entry.replay_direct();
            if !replay.is_empty() {
                let _ = entry.send_batch_to_direct(&replay);
            }
        }
    }

    fn detach_writer(&self, key: &Key, pump: u64) {
        let mut state = lock(&self.state);
        if let Some(entry) = state.entries.get_mut(key) {
            let was_primary = entry.direct.first().is_some_and(|(owner, _)| *owner == pump);
            entry.direct.retain(|(owner, _)| *owner != pump);
            if was_primary && entry.relay_pending == 0 {
                let replay = entry.replay_direct();
                if !replay.is_empty() {
                    let _ = entry.send_batch_to_direct(&replay);
                }
            }
        }
    }

    #[doc(hidden)]
    pub fn direct_attached(&self, target: &str, terminal_id: &str) -> bool {
        lock(&self.state)
            .entries
            .get_mut(&(target.to_owned(), terminal_id.to_owned()))
            .is_some_and(|entry| entry.live_direct().is_some())
    }

    pub async fn subscribe(
        &self,
        relay: Arc<dyn Relay>,
        direct: Option<Arc<dyn Direct>>,
        target: &str,
        terminal_id: &str,
        after_seq: u64,
        host_replies: bool,
    ) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
        self.subscribe_tracked(relay, direct, target, terminal_id, after_seq, host_replies)
            .await
            .map(|(events, _)| events)
    }

    pub async fn subscribe_tracked(
        &self,
        relay: Arc<dyn Relay>,
        direct: Option<Arc<dyn Direct>>,
        target: &str,
        terminal_id: &str,
        after_seq: u64,
        host_replies: bool,
    ) -> Result<
        (
            BoxStream<'static, serde_json::Value>,
            watch::Receiver<TerminalPath>,
        ),
        RpcError,
    > {
        let key = (target.to_owned(), terminal_id.to_owned());
        let mut first = None;
        if let Some(direct) = &direct
            && direct.ready(target).await
        {
            match tokio::time::timeout(
                DIRECT_ATTACH_BUDGET,
                attach_direct(
                    direct.as_ref(),
                    target,
                    terminal_id,
                    after_seq,
                    &self.client,
                    host_replies,
                ),
            )
            .await
            {
                Ok(Ok(link)) => first = Some(Source::Direct(link)),
                Ok(Err(error)) => tracing::debug!(%error, "direct terminal attach failed"),
                Err(_) => tracing::debug!("direct terminal attach timed out"),
            }
        }
        let first = match first {
            Some(source) => source,
            None => Source::Relay(
                relay_subscribe(relay.as_ref(), target, terminal_id, after_seq, host_replies)
                    .await?,
            ),
        };
        let (out, events) = mpsc::unbounded_channel();
        let (path, path_rx) = watch::channel(match first {
            Source::Direct(_) => TerminalPath::Direct,
            Source::Relay(_) => TerminalPath::Relay,
        });
        let id = self.pumps.fetch_add(1, Ordering::Relaxed);
        if let Source::Direct(link) = &first {
            self.attach_writer(&key, id, link.outgoing.clone());
        }
        tokio::spawn(
            Pump {
                id,
                hub: self.clone(),
                key,
                relay,
                direct,
                out,
                last_seq: Arc::new(AtomicU64::new(after_seq)),
                host_replies,
                path,
            }
            .run(first),
        );
        let events = futures::stream::unfold(events, |mut events| async move {
            events.recv().await.map(|event| (event, events))
        })
        .boxed();
        Ok((events, path_rx))
    }
}

async fn attach_direct(
    direct: &dyn Direct,
    target: &str,
    terminal_id: &str,
    after_seq: u64,
    client: &str,
    host_replies: bool,
) -> anyhow::Result<Link> {
    let io = direct.open(target, &link::service_id(terminal_id)).await?;
    link::attach_with_host_replies(io, after_seq, client, host_replies).await
}

async fn relay_subscribe(
    relay: &dyn Relay,
    target: &str,
    terminal_id: &str,
    after_seq: u64,
    host_replies: bool,
) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
    relay
        .subscribe(
            target,
            methods::SUBSCRIBE_TERMINAL,
            serde_json::json!({
                "terminalId": terminal_id,
                "afterSeq": after_seq,
                "targetDeviceId": target,
                "hostReplies": host_replies,
            }),
        )
        .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForwardOutcome {
    Acked,
    Refused,
    Failed,
}

async fn relay_writer(
    hub: RemoteTerminals,
    key: Key,
    relay: Arc<dyn Relay>,
    mut rx: mpsc::UnboundedReceiver<RelayItem>,
) {
    loop {
        let item = match tokio::time::timeout(RELAY_QUEUE_IDLE, rx.recv()).await {
            Ok(Some(item)) => item,
            Ok(None) => return,
            Err(_) => {
                let mut state = lock(&hub.state);
                if let Ok(item) = rx.try_recv() {
                    drop(state);
                    finish_relay_item(&hub, &key, relay.as_ref(), item).await;
                    continue;
                }
                if let Some(entry) = state.entries.get_mut(&key)
                    && entry.relay_pending == 0
                {
                    entry.relay = None;
                }
                return;
            }
        };
        finish_relay_item(&hub, &key, relay.as_ref(), item).await;
    }
}

async fn finish_relay_item(hub: &RemoteTerminals, key: &Key, relay: &dyn Relay, item: RelayItem) {
    let outcome = forward_one(hub, key, relay, &item).await;
    let mut state = lock(&hub.state);
    let Some(entry) = state.entries.get_mut(key) else {
        return;
    };
    match outcome {
        ForwardOutcome::Acked => match &item {
            RelayItem::Input { seq, .. } => entry.ack_input(*seq),
            RelayItem::Resize { id, .. } => entry.ack_resize(*id),
        },
        ForwardOutcome::Refused => entry.retire_refused(&item),
        ForwardOutcome::Failed => entry.mark_relay_failed(&item),
    }
    entry.relay_pending = entry.relay_pending.saturating_sub(1);
    if entry.relay_pending == 0 && !entry.unacked.is_empty() {
        let replay = entry.replay_direct();
        let _ = entry.send_batch_to_direct(&replay);
    }
}

async fn forward_one(
    hub: &RemoteTerminals,
    key: &Key,
    relay: &dyn Relay,
    item: &RelayItem,
) -> ForwardOutcome {
    let mut delay = Duration::from_millis(200);
    for attempt in 1..=RELAY_WRITE_ATTEMPTS {
        let outcome = forward_once(hub, key, relay, item).await;
        if outcome != ForwardOutcome::Failed {
            return outcome;
        }
        let live = lock(&hub.state).entries.contains_key(key);
        if !live || attempt == RELAY_WRITE_ATTEMPTS {
            return ForwardOutcome::Failed;
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_secs(2));
    }
    ForwardOutcome::Failed
}

async fn forward_once(
    hub: &RemoteTerminals,
    key: &Key,
    relay: &dyn Relay,
    item: &RelayItem,
) -> ForwardOutcome {
    use base64::Engine as _;
    let (target, terminal_id) = key;
    let (method, params) = match item {
        RelayItem::Input { seq, bytes } => (
            methods::WRITE_TERMINAL,
            serde_json::json!({
                "terminalId": terminal_id,
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "targetDeviceId": target,
                "clientId": &*hub.client,
                "inputSeq": seq,
            }),
        ),
        RelayItem::Resize { cols, rows, .. } => (
            methods::RESIZE_TERMINAL,
            serde_json::json!({
                "terminalId": terminal_id,
                "cols": cols,
                "rows": rows,
                "targetDeviceId": target,
            }),
        ),
    };
    match relay.call(target, method, params).await {
        Ok(_) => ForwardOutcome::Acked,
        Err(RpcError::Failed(error) | RpcError::BadParams(error)) => {
            tracing::debug!(%error, method, "relayed terminal write refused");
            ForwardOutcome::Refused
        }
        Err(error) => {
            tracing::debug!(%error, method, "relayed terminal write failed");
            ForwardOutcome::Failed
        }
    }
}

enum Source {
    Direct(Link),
    Relay(BoxStream<'static, serde_json::Value>),
}

enum Ended {
    Done,
    Lost,
    Upgrade(Link),
}

struct Pump {
    id: u64,
    hub: RemoteTerminals,
    key: Key,
    relay: Arc<dyn Relay>,
    direct: Option<Arc<dyn Direct>>,
    out: mpsc::UnboundedSender<serde_json::Value>,
    last_seq: Arc<AtomicU64>,
    host_replies: bool,
    path: watch::Sender<TerminalPath>,
}

impl Pump {
    async fn run(mut self, mut source: Source) {
        loop {
            let ended = match source {
                Source::Direct(link) => self.pump_direct(link).await,
                Source::Relay(stream) => {
                    self.path.send_replace(TerminalPath::Relay);
                    self.pump_relay(stream).await
                }
            };
            source = match ended {
                Ended::Done => break,
                Ended::Upgrade(link) => Source::Direct(link),
                Ended::Lost => {
                    let (target, terminal_id) = &self.key;
                    let after_seq = self.last_seq.load(Ordering::Acquire);
                    match relay_subscribe(
                        self.relay.as_ref(),
                        target,
                        terminal_id,
                        after_seq,
                        self.host_replies,
                    )
                    .await
                    {
                        Ok(stream) => {
                            self.hub.replay(&self.key, &self.relay);
                            Source::Relay(stream)
                        }
                        Err(error) => {
                            tracing::debug!(%error, "terminal relay resume failed");
                            break;
                        }
                    }
                }
            };
        }
        self.hub.detach_writer(&self.key, self.id);
    }

    fn deliver(&mut self, event: &TerminalEvent, value: serde_json::Value) -> bool {
        let (seq, exit) = match event {
            TerminalEvent::Data { seq, .. } => (*seq, false),
            TerminalEvent::Exit { seq, .. } => (*seq, true),
        };
        if seq <= self.last_seq.load(Ordering::Acquire) {
            return true;
        }
        self.last_seq.store(seq, Ordering::Release);
        if exit {
            self.hub.ended(&self.key.0, &self.key.1);
        }
        self.out.send(value).is_ok() && !exit
    }

    async fn pump_direct(&mut self, link: Link) -> Ended {
        let Link {
            outgoing,
            mut events,
            mut acks,
        } = link;
        self.hub.attach_writer(&self.key, self.id, outgoing);
        self.path.send_replace(TerminalPath::Direct);
        let ended = loop {
            tokio::select! {
                event = events.recv() => {
                    let Some(event) = event else { break Ended::Lost };
                    let Ok(value) = serde_json::to_value(&event) else { continue };
                    if !self.deliver(&event, value) {
                        break Ended::Done;
                    }
                }
                Some(seq) = acks.recv() => self.hub.ack(&self.key, seq),
                _ = self.out.closed() => break Ended::Done,
            }
        };
        self.hub.detach_writer(&self.key, self.id);
        ended
    }

    async fn pump_relay(&mut self, mut stream: BoxStream<'static, serde_json::Value>) -> Ended {
        let (target, terminal_id) = (self.key.0.clone(), self.key.1.clone());
        let direct = self.direct.clone();
        let last_seq = self.last_seq.clone();
        let client = self.hub.client.clone();
        let host_replies = self.host_replies;
        let mut upgrade: futures::future::BoxFuture<'static, Link> = Box::pin(async move {
            let Some(direct) = direct else {
                return futures::future::pending::<Link>().await;
            };
            let mut retry = UPGRADE_RETRY_MIN;
            loop {
                let mut changed = std::pin::pin!(direct.changed());
                let attempt = async {
                    let io = direct.open(&target, &link::service_id(&terminal_id)).await?;
                    let after_seq = last_seq.load(Ordering::Acquire);
                    link::attach_with_host_replies(io, after_seq, &client, host_replies).await
                };
                let restarted = tokio::select! {
                    result = attempt => match result {
                        Ok(link) => return link,
                        Err(error) => {
                            tracing::debug!(%error, "direct terminal upgrade failed; staying on the relay");
                            false
                        }
                    },
                    _ = &mut changed => {
                        retry = UPGRADE_RETRY_MIN;
                        true
                    }
                };
                if restarted {
                    continue;
                }
                tokio::select! {
                    _ = tokio::time::sleep(retry) => retry = (retry * 2).min(UPGRADE_RETRY_MAX),
                    _ = &mut changed => retry = UPGRADE_RETRY_MIN,
                }
            }
        });
        loop {
            tokio::select! {
                item = stream.next() => {
                    let Some(value) = item else { return Ended::Done };
                    let Ok(event) = serde_json::from_value::<TerminalEvent>(value.clone()) else {
                        continue;
                    };
                    if !self.deliver(&event, value) {
                        return Ended::Done;
                    }
                }
                link = &mut upgrade => return Ended::Upgrade(link),
                _ = self.out.closed() => return Ended::Done,
            }
        }
    }
}
