use std::collections::{HashMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use cielon_preview::mux::BoxIo;
use cielon_proto::TerminalEvent;
use cielon_rpc::{RpcError, methods};
use cielon_term_link::link::{self, HostTerminals, Outgoing};
use cielon_term_link::remote::{Direct, Relay, RemoteTerminals, TerminalPath, Write};
use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::sync::{mpsc, watch};
use tokio::time::Sleep;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Default)]
struct FaultHandle {
    blackhole_writes: Arc<AtomicBool>,
    blackhole_reads: Arc<AtomicBool>,
    cut: Arc<AtomicBool>,
    write_limit: Arc<Mutex<Option<usize>>>,
    write_delay: Arc<Mutex<Option<Duration>>>,
    read_delay: Arc<Mutex<Option<Duration>>>,
}

impl FaultHandle {
    fn set_blackhole_writes(&self, on: bool) {
        self.blackhole_writes.store(on, Ordering::SeqCst);
    }
    fn cut(&self) {
        self.cut.store(true, Ordering::SeqCst);
    }
    fn set_write_delay(&self, delay: Option<Duration>) {
        *lock(&self.write_delay) = delay;
    }
    fn set_read_delay(&self, delay: Option<Duration>) {
        *lock(&self.read_delay) = delay;
    }
    fn fail_after_write_bytes(&self, bytes: usize) {
        *lock(&self.write_limit) = Some(bytes);
    }
}

struct FaultyIo {
    inner: DuplexStream,
    faults: FaultHandle,
    pending_write_sleep: Option<Pin<Box<Sleep>>>,
    pending_read_sleep: Option<Pin<Box<Sleep>>>,
}

impl FaultyIo {
    fn new(inner: DuplexStream, faults: FaultHandle) -> Self {
        Self {
            inner,
            faults,
            pending_write_sleep: None,
            pending_read_sleep: None,
        }
    }
}

impl AsyncRead for FaultyIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.faults.cut.load(Ordering::SeqCst) {
            return Poll::Ready(Ok(()));
        }
        if self.faults.blackhole_reads.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        if let Some(sleep) = self.pending_read_sleep.as_mut() {
            match sleep.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(()) => self.pending_read_sleep = None,
            }
        } else {
            let read_delay = *lock(&self.faults.read_delay);
            if let Some(delay) = read_delay {
                let mut sleep = Box::pin(tokio::time::sleep(delay));
                if sleep.as_mut().poll(cx).is_pending() {
                    self.pending_read_sleep = Some(sleep);
                    return Poll::Pending;
                }
            }
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for FaultyIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.faults.cut.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "link cut")));
        }
        if self.faults.blackhole_writes.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        if let Some(sleep) = self.pending_write_sleep.as_mut() {
            match sleep.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(()) => self.pending_write_sleep = None,
            }
        } else {
            let write_delay = *lock(&self.faults.write_delay);
            if let Some(delay) = write_delay {
                let mut sleep = Box::pin(tokio::time::sleep(delay));
                if sleep.as_mut().poll(cx).is_pending() {
                    self.pending_write_sleep = Some(sleep);
                    return Poll::Pending;
                }
            }
        }
        let mut slice = buf;
        {
            let mut limit = lock(&self.faults.write_limit);
            if let Some(rem) = limit.as_mut() {
                if *rem == 0 {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "write limit reached",
                    )));
                }
                let take = slice.len().min(*rem);
                slice = &slice[..take];
                *rem -= take;
            }
        }
        Pin::new(&mut self.inner).poll_write(cx, slice)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.faults.cut.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::Error::new(io::ErrorKind::BrokenPipe, "link cut")));
        }
        if self.faults.blackhole_writes.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.faults.blackhole_writes.load(Ordering::SeqCst) {
            return Poll::Pending;
        }
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HostOp {
    Input {
        via: &'static str,
        client: String,
        seq: u64,
        bytes: Vec<u8>,
    },
    Resize {
        via: &'static str,
        cols: u16,
        rows: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SubRecord {
    via: &'static str,
    terminal_id: String,
    after_seq: u64,
    host_replies: bool,
}

struct MockTerminalState {
    next_seq: u64,
    history: Vec<TerminalEvent>,
    subscribers: Vec<mpsc::UnboundedSender<TerminalEvent>>,
    applied: HashMap<String, u64>,
    ops: Vec<HostOp>,
    subs: Vec<SubRecord>,
    fail_writes_remaining: usize,
    fail_subscribe: Option<String>,
    echo_inputs: bool,
}

impl Default for MockTerminalState {
    fn default() -> Self {
        Self {
            next_seq: 0,
            history: Vec::new(),
            subscribers: Vec::new(),
            applied: HashMap::new(),
            ops: Vec::new(),
            subs: Vec::new(),
            fail_writes_remaining: 0,
            fail_subscribe: None,
            echo_inputs: false,
        }
    }
}

#[derive(Clone, Default)]
struct MockHost {
    state: Arc<Mutex<MockTerminalState>>,
}

impl MockHost {
    fn emit_data(&self, bytes: &[u8]) -> u64 {
        let mut st = lock(&self.state);
        st.next_seq += 1;
        let seq = st.next_seq;
        let event = TerminalEvent::Data {
            seq,
            data: BASE64.encode(bytes),
        };
        st.history.push(event.clone());
        st.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
        seq
    }

    fn emit_exit(&self, code: i32) -> u64 {
        let mut st = lock(&self.state);
        st.next_seq += 1;
        let seq = st.next_seq;
        let event = TerminalEvent::Exit {
            seq,
            exit_code: code,
            signal: None,
        };
        st.history.push(event.clone());
        st.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
        seq
    }

    fn emit_raw_to_subscribers(&self, event: TerminalEvent) {
        let mut st = lock(&self.state);
        st.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }

    fn set_echo(&self, on: bool) {
        lock(&self.state).echo_inputs = on;
    }

    fn fail_next_writes(&self, count: usize) {
        lock(&self.state).fail_writes_remaining = count;
    }

    fn fail_subscribe(&self, err: Option<&str>) {
        lock(&self.state).fail_subscribe = err.map(str::to_owned);
    }

    fn ops(&self) -> Vec<HostOp> {
        lock(&self.state).ops.clone()
    }

    fn subs(&self) -> Vec<SubRecord> {
        lock(&self.state).subs.clone()
    }

    fn subscribe_via(
        &self,
        via: &'static str,
        terminal_id: &str,
        after_seq: u64,
        host_replies: bool,
    ) -> Result<mpsc::UnboundedReceiver<TerminalEvent>, String> {
        let mut st = lock(&self.state);
        if let Some(err) = &st.fail_subscribe {
            return Err(err.clone());
        }
        st.subs.push(SubRecord {
            via,
            terminal_id: terminal_id.to_owned(),
            after_seq,
            host_replies,
        });
        let (tx, rx) = mpsc::unbounded_channel();
        for event in &st.history {
            let seq = match event {
                TerminalEvent::Data { seq, .. } | TerminalEvent::Exit { seq, .. } => *seq,
            };
            if seq > after_seq {
                let _ = tx.send(event.clone());
            }
        }
        st.subscribers.push(tx);
        Ok(rx)
    }

    fn apply_input(
        &self,
        via: &'static str,
        client: &str,
        seq: u64,
        bytes: &[u8],
    ) -> Result<bool, String> {
        let mut st = lock(&self.state);
        if st.fail_writes_remaining > 0 {
            st.fail_writes_remaining -= 1;
            return Err("simulated pty write failure".into());
        }
        let applied = st.applied.get(client).copied().unwrap_or(0);
        if seq <= applied {
            return Ok(false);
        }
        st.applied.insert(client.to_owned(), seq);
        st.ops.push(HostOp::Input {
            via,
            client: client.to_owned(),
            seq,
            bytes: bytes.to_vec(),
        });
        if st.echo_inputs {
            st.next_seq += 1;
            let event = TerminalEvent::Data {
                seq: st.next_seq,
                data: BASE64.encode(bytes),
            };
            st.history.push(event.clone());
            st.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
        }
        Ok(true)
    }

    fn apply_resize(&self, via: &'static str, cols: u16, rows: u16) -> Result<(), String> {
        let mut st = lock(&self.state);
        st.ops.push(HostOp::Resize { via, cols, rows });
        Ok(())
    }
}

impl HostTerminals for MockHost {
    fn subscribe(
        &self,
        terminal_id: &str,
        after_seq: u64,
    ) -> Result<mpsc::UnboundedReceiver<TerminalEvent>, String> {
        self.subscribe_via("direct", terminal_id, after_seq, true)
    }

    fn subscribe_with_host_replies(
        &self,
        terminal_id: &str,
        after_seq: u64,
        host_replies: bool,
    ) -> Result<mpsc::UnboundedReceiver<TerminalEvent>, String> {
        self.subscribe_via("direct", terminal_id, after_seq, host_replies)
    }

    fn write_sequenced(
        &self,
        _terminal_id: &str,
        client: &str,
        seq: u64,
        bytes: &[u8],
    ) -> Result<bool, String> {
        self.apply_input("direct", client, seq, bytes)
    }

    fn resize(&self, _terminal_id: &str, cols: u16, rows: u16) -> Result<(), String> {
        self.apply_resize("direct", cols, rows)
    }
}

struct MockRelay {
    host: MockHost,
    call_delay: Mutex<Duration>,
    subscribe_delay: Mutex<Duration>,
    fail_transport_calls: AtomicUsize,
    refuse_calls: AtomicUsize,
    fail_subscribes: AtomicUsize,
    call_count: AtomicUsize,
    subscribe_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl MockRelay {
    fn new(host: MockHost) -> Arc<Self> {
        Arc::new(Self {
            host,
            call_delay: Mutex::new(Duration::ZERO),
            subscribe_delay: Mutex::new(Duration::ZERO),
            fail_transport_calls: AtomicUsize::new(0),
            refuse_calls: AtomicUsize::new(0),
            fail_subscribes: AtomicUsize::new(0),
            call_count: AtomicUsize::new(0),
            subscribe_gate: Mutex::new(None),
        })
    }

    fn set_call_delay(&self, d: Duration) {
        *lock(&self.call_delay) = d;
    }

    fn set_subscribe_gate(&self, gate: Option<Arc<tokio::sync::Notify>>) {
        *lock(&self.subscribe_gate) = gate;
    }
}

#[async_trait]
impl Relay for MockRelay {
    async fn call(
        &self,
        _target: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, RpcError> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let delay = *lock(&self.call_delay);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if self
            .fail_transport_calls
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(RpcError::Transport("relay transient fault".into()));
        }
        if self
            .refuse_calls
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(RpcError::Failed("write refused".into()));
        }
        match method {
            methods::WRITE_TERMINAL => {
                let client = params["clientId"].as_str().unwrap_or("");
                let seq = params["inputSeq"].as_u64().unwrap_or(0);
                let bytes = BASE64
                    .decode(params["data"].as_str().unwrap_or(""))
                    .unwrap_or_default();
                self.host
                    .apply_input("relay", client, seq, &bytes)
                    .map_err(RpcError::Failed)?;
            }
            methods::RESIZE_TERMINAL => {
                let cols = params["cols"].as_u64().unwrap() as u16;
                let rows = params["rows"].as_u64().unwrap() as u16;
                self.host
                    .apply_resize("relay", cols, rows)
                    .map_err(RpcError::Failed)?;
            }
            other => return Err(RpcError::UnknownMethod(other.into())),
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    async fn subscribe(
        &self,
        _target: &str,
        _method: &str,
        params: serde_json::Value,
    ) -> Result<BoxStream<'static, serde_json::Value>, RpcError> {
        let gate = lock(&self.subscribe_gate).clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        let delay = *lock(&self.subscribe_delay);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if self
            .fail_subscribes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(RpcError::Transport("relay subscribe failed".into()));
        }
        let tid = params["terminalId"].as_str().unwrap_or("");
        let after_seq = params["afterSeq"].as_u64().unwrap_or(0);
        let host_replies = params["hostReplies"].as_bool().unwrap_or(true);
        let rx = self
            .host
            .subscribe_via("relay", tid, after_seq, host_replies)
            .map_err(RpcError::Failed)?;
        Ok(futures::stream::unfold(rx, |mut rx| async move {
            let event = rx.recv().await?;
            Some((serde_json::to_value(event).unwrap(), rx))
        })
        .boxed())
    }
}

enum OpenPlan {
    Fail(&'static str),
    Serve(FaultHandle),
    BlackholeHandshake,
    ErrorFrame(&'static str),
    SilentAfterPong,
    MidFrameEof,
    SlowServe(Duration),
}

struct MockDirect {
    host: MockHost,
    ready: AtomicBool,
    plans: Mutex<VecDeque<OpenPlan>>,
    default_serve: AtomicBool,
    open_attempts: AtomicUsize,
    changes: watch::Sender<u64>,
    handles: Mutex<Vec<FaultHandle>>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl MockDirect {
    fn new(host: MockHost) -> Arc<Self> {
        Arc::new(Self {
            host,
            ready: AtomicBool::new(false),
            plans: Mutex::new(VecDeque::new()),
            default_serve: AtomicBool::new(false),
            open_attempts: AtomicUsize::new(0),
            changes: watch::channel(0).0,
            handles: Mutex::new(Vec::new()),
            tasks: Mutex::new(Vec::new()),
        })
    }

    fn push_plan(&self, plan: OpenPlan) {
        lock(&self.plans).push_back(plan);
    }

    fn notify_changed(&self) {
        self.changes.send_modify(|n| *n += 1);
    }

    fn cut_all(&self) {
        for h in lock(&self.handles).iter() {
            h.cut();
        }
        for t in lock(&self.tasks).drain(..) {
            t.abort();
        }
    }
}

#[async_trait]
impl Direct for MockDirect {
    async fn ready(&self, _device: &str) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    async fn open(&self, _device: &str, service: &str) -> anyhow::Result<BoxIo> {
        self.open_attempts.fetch_add(1, Ordering::SeqCst);
        let id = service
            .strip_prefix(link::SERVICE_PREFIX)
            .unwrap_or(service)
            .to_owned();
        let plan = lock(&self.plans).pop_front().unwrap_or_else(|| {
            if self.default_serve.load(Ordering::SeqCst) {
                OpenPlan::Serve(FaultHandle::default())
            } else {
                OpenPlan::Fail("direct unavailable")
            }
        });
        match plan {
            OpenPlan::Fail(msg) => anyhow::bail!("{msg}"),
            OpenPlan::Serve(faults) => {
                let (viewer, host_io) = tokio::io::duplex(64 * 1024);
                lock(&self.handles).push(faults.clone());
                let host = self.host.clone();
                let task = tokio::spawn(link::serve(host, id, host_io));
                lock(&self.tasks).push(task);
                Ok(Box::new(FaultyIo::new(viewer, faults)))
            }
            OpenPlan::BlackholeHandshake => {
                let (viewer, mut host_io) = tokio::io::duplex(64 * 1024);
                let task = tokio::spawn(async move {
                    let mut buf = [0u8; 256];
                    while matches!(host_io.read(&mut buf).await, Ok(n) if n > 0) {}
                });
                lock(&self.tasks).push(task);
                Ok(Box::new(viewer))
            }
            OpenPlan::ErrorFrame(msg) => {
                let (viewer, mut host_io) = tokio::io::duplex(64 * 1024);
                let msg = msg.to_owned();
                let task = tokio::spawn(async move {
                    let mut frame = Vec::new();
                    frame.push(18u8); // ERROR
                    frame.extend_from_slice(&(msg.len() as u32).to_be_bytes());
                    frame.extend_from_slice(msg.as_bytes());
                    let _ = host_io.write_all(&frame).await;
                    let _ = host_io.shutdown().await;
                });
                lock(&self.tasks).push(task);
                Ok(Box::new(viewer))
            }
            OpenPlan::SilentAfterPong => {
                let (viewer, mut host_io) = tokio::io::duplex(64 * 1024);
                let task = tokio::spawn(async move {
                    // Send a PONG (19) with 8-byte payload, then silently eat all further input.
                    let _ = host_io
                        .write_all(&[19, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0])
                        .await;
                    let mut sink = [0u8; 1024];
                    while matches!(host_io.read(&mut sink).await, Ok(n) if n > 0) {}
                });
                lock(&self.tasks).push(task);
                Ok(Box::new(viewer))
            }
            OpenPlan::MidFrameEof => {
                let (viewer, mut host_io) = tokio::io::duplex(64 * 1024);
                let task = tokio::spawn(async move {
                    let _ = host_io.write_all(&[16, 0, 0, 0, 50, 1, 2, 3]).await;
                    let _ = host_io.shutdown().await;
                });
                lock(&self.tasks).push(task);
                Ok(Box::new(viewer))
            }
            OpenPlan::SlowServe(delay) => {
                let (viewer, host_io) = tokio::io::duplex(64 * 1024);
                let host = self.host.clone();
                let task = tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    link::serve(host, id, host_io).await;
                });
                lock(&self.tasks).push(task);
                Ok(Box::new(viewer))
            }
        }
    }

    async fn changed(&self) {
        let mut rx = self.changes.subscribe();
        let _ = rx.changed().await;
    }
}

struct TermLinkRig {
    host: MockHost,
    relay: Arc<MockRelay>,
    direct: Arc<MockDirect>,
    hub: RemoteTerminals,
}

impl TermLinkRig {
    fn new() -> Self {
        let host = MockHost::default();
        let relay = MockRelay::new(host.clone());
        let direct = MockDirect::new(host.clone());
        Self {
            host,
            relay,
            direct,
            hub: RemoteTerminals::default(),
        }
    }

    fn relay_arc(&self) -> Arc<dyn Relay> {
        self.relay.clone()
    }

    fn direct_arc(&self) -> Arc<dyn Direct> {
        self.direct.clone()
    }

    fn send(&self, write: Write) -> Result<(), RpcError> {
        self.hub.send(&self.relay_arc(), "host", "term-1", write)
    }

    async fn subscribe(
        &self,
        after_seq: u64,
        host_replies: bool,
    ) -> (
        BoxStream<'static, serde_json::Value>,
        watch::Receiver<TerminalPath>,
    ) {
        self.hub
            .subscribe_tracked(
                self.relay_arc(),
                Some(self.direct_arc()),
                "host",
                "term-1",
                after_seq,
                host_replies,
            )
            .await
            .unwrap()
    }
}

async fn settle(steps: usize) {
    for _ in 0..steps {
        tokio::task::yield_now().await;
    }
}

async fn recv_event(stream: &mut BoxStream<'static, serde_json::Value>) -> TerminalEvent {
    let val = stream.next().await.expect("expected terminal event");
    serde_json::from_value(val).unwrap()
}

fn decode_data(event: &TerminalEvent) -> (u64, Vec<u8>) {
    match event {
        TerminalEvent::Data { seq, data } => (*seq, BASE64.decode(data).unwrap()),
        other => panic!("expected Data, got {other:?}"),
    }
}

async fn read_raw_frame<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<(u8, Vec<u8>)> {
    let kind = r.read_u8().await?;
    let len = r.read_u32().await? as usize;
    let mut payload = vec![0; len];
    r.read_exact(&mut payload).await?;
    Ok((kind, payload))
}

async fn write_raw_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    kind: u8,
    payload: &[u8],
) -> io::Result<()> {
    w.write_u8(kind).await?;
    w.write_u32(payload.len() as u32).await?;
    w.write_all(payload).await?;
    w.flush().await
}

// ============================================================================
// Part 1: Direct wire protocol & link::{attach, attach_with_host_replies, serve}
// ============================================================================

#[tokio::test(start_paused = true)]
async fn link_01_happy_path_data_input_ack_resize_exit() {
    let host = MockHost::default();
    host.set_echo(true);
    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(link::serve(host.clone(), "t1".into(), host_io));

    let mut lnk = link::attach(viewer_io, 0, "viewer-1").await.unwrap();
    lnk.outgoing
        .send(Outgoing::Resize { cols: 120, rows: 40 })
        .unwrap();
    lnk.outgoing
        .send(Outgoing::Input {
            seq: 1,
            bytes: b"hello".to_vec(),
        })
        .unwrap();

    assert_eq!(lnk.acks.recv().await, Some(1));
    let (seq, data) = decode_data(&lnk.events.recv().await.unwrap());
    assert_eq!(seq, 1);
    assert_eq!(data, b"hello");

    host.emit_exit(0);
    assert!(matches!(
        lnk.events.recv().await,
        Some(TerminalEvent::Exit { exit_code: 0, .. })
    ));
    assert!(lnk.events.recv().await.is_none());
    server.await.unwrap();

    assert_eq!(
        host.ops(),
        vec![
            HostOp::Resize {
                via: "direct",
                cols: 120,
                rows: 40
            },
            HostOp::Input {
                via: "direct",
                client: "viewer-1".into(),
                seq: 1,
                bytes: b"hello".to_vec()
            },
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn link_02_host_replies_false_preserved_over_attach_wire() {
    let host = MockHost::default();
    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let _server = tokio::spawn(link::serve(host.clone(), "t1".into(), host_io));

    let _lnk = link::attach_with_host_replies(viewer_io, 7, "cli-a", false)
        .await
        .unwrap();
    let subs = host.subs();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].after_seq, 7);
    assert!(!subs[0].host_replies, "host_replies=false must survive ATTACH");
}

#[tokio::test(start_paused = true)]
async fn link_03_host_replies_true_uses_exact_legacy_attach_wire_format() {
    let (viewer_io, mut host_io) = tokio::io::duplex(64 * 1024);
    let spy = tokio::spawn(async move {
        let (kind, payload) = read_raw_frame(&mut host_io).await.unwrap();
        assert_eq!(kind, 1, "ATTACH frame kind");
        assert_eq!(&payload[..8], &42u64.to_be_bytes());
        assert_eq!(
            &payload[8..],
            b"client-legacy",
            "host_replies=true must emit exact legacy payload without trailing NUL"
        );
        // Reply PONG so attach completes cleanly.
        write_raw_frame(&mut host_io, 19, &0u64.to_be_bytes())
            .await
            .unwrap();
    });
    let _lnk = link::attach_with_host_replies(viewer_io, 42, "client-legacy", true)
        .await
        .unwrap();
    spy.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn link_04_older_legacy_client_attaches_to_newer_server_with_host_replies_true() {
    let host = MockHost::default();
    let (mut viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let _server = tokio::spawn(link::serve(host.clone(), "t1".into(), host_io));

    // Legacy ATTACH: [after_seq:8][client] with no flags trailer.
    let mut payload = 3u64.to_be_bytes().to_vec();
    payload.extend_from_slice(b"old-client");
    write_raw_frame(&mut viewer_io, 1, &payload).await.unwrap();
    write_raw_frame(&mut viewer_io, 4, &99u64.to_be_bytes())
        .await
        .unwrap();

    let (kind, pong) = read_raw_frame(&mut viewer_io).await.unwrap();
    assert_eq!(kind, 19);
    assert_eq!(pong, 99u64.to_be_bytes());
    let subs = host.subs();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].after_seq, 3);
    assert!(subs[0].host_replies);
}

#[tokio::test(start_paused = true)]
async fn link_05_newer_client_host_replies_false_attaches_to_older_legacy_server() {
    let (viewer_io, mut legacy_server) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let (kind, payload) = read_raw_frame(&mut legacy_server).await.unwrap();
        assert_eq!(kind, 1);
        // Legacy server parses payload[8..] as non-empty UTF-8 string.
        let client = String::from_utf8_lossy(&payload[8..]).into_owned();
        assert!(!client.is_empty());
        assert!(client.starts_with("new-client"));
        let (ping_kind, ping_payload) = read_raw_frame(&mut legacy_server).await.unwrap();
        assert_eq!(ping_kind, 4);
        write_raw_frame(&mut legacy_server, 19, &ping_payload)
            .await
            .unwrap();
    });
    let _lnk = link::attach_with_host_replies(viewer_io, 0, "new-client", false)
        .await
        .unwrap();
    server.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn link_06_empty_client_attach_rejected_with_error() {
    let host = MockHost::default();
    let (mut viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(link::serve(host, "t1".into(), host_io));

    // Empty client with NUL+flags trailer
    let mut payload = 0u64.to_be_bytes().to_vec();
    payload.extend_from_slice(&[0, 0]);
    write_raw_frame(&mut viewer_io, 1, &payload).await.unwrap();
    let (kind, msg) = read_raw_frame(&mut viewer_io).await.unwrap();
    assert_eq!(kind, 18);
    assert_eq!(String::from_utf8_lossy(&msg), "expected attach");
    server.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn link_07_malformed_short_attach_rejected_with_error() {
    let host = MockHost::default();
    let (mut viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(link::serve(host, "t1".into(), host_io));

    write_raw_frame(&mut viewer_io, 1, &[1, 2, 3]).await.unwrap();
    let (kind, msg) = read_raw_frame(&mut viewer_io).await.unwrap();
    assert_eq!(kind, 18);
    assert_eq!(String::from_utf8_lossy(&msg), "expected attach");
    server.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn link_08_subscribe_error_propagated_to_attach() {
    let host = MockHost::default();
    host.fail_subscribe(Some("terminal not found"));
    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(link::serve(host, "missing".into(), host_io));

    let err = link::attach(viewer_io, 0, "viewer").await.err().unwrap();
    assert!(err.to_string().contains("terminal not found"), "{err}");
    server.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn link_09_serve_never_acks_failed_write_sequenced() {
    let host = MockHost::default();
    host.fail_next_writes(1);
    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let _server = tokio::spawn(link::serve(host.clone(), "t1".into(), host_io));

    let mut lnk = link::attach(viewer_io, 0, "v1").await.unwrap();
    lnk.outgoing
        .send(Outgoing::Input {
            seq: 1,
            bytes: b"fail-me".to_vec(),
        })
        .unwrap();
    lnk.outgoing
        .send(Outgoing::Input {
            seq: 2,
            bytes: b"ok-me".to_vec(),
        })
        .unwrap();

    // Only seq 2 should be ACKed; seq 1 failed and must NEVER be ACKed!
    let first_ack = tokio::time::timeout(Duration::from_secs(2), lnk.acks.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first_ack, 2, "failed write seq=1 must never be ACKed");
    assert!(lnk.acks.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn link_10_serve_acks_duplicate_write_sequenced_ok_false() {
    let host = MockHost::default();
    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let _server = tokio::spawn(link::serve(host.clone(), "t1".into(), host_io));

    let mut lnk = link::attach(viewer_io, 0, "v1").await.unwrap();
    lnk.outgoing
        .send(Outgoing::Input {
            seq: 1,
            bytes: b"once".to_vec(),
        })
        .unwrap();
    lnk.outgoing
        .send(Outgoing::Input {
            seq: 1,
            bytes: b"once".to_vec(),
        })
        .unwrap();

    assert_eq!(lnk.acks.recv().await, Some(1));
    assert_eq!(lnk.acks.recv().await, Some(1));
    assert_eq!(host.ops().len(), 1, "duplicate seq=1 applied only once");
}

#[tokio::test(start_paused = true)]
async fn link_11_attach_handshake_times_out_when_send_window_blackholed() {
    let (viewer_io, _host_io) = tokio::io::duplex(64);
    let faults = FaultHandle::default();
    faults.set_blackhole_writes(true);
    let io = FaultyIo::new(viewer_io, faults);

    let err = link::attach(io, 0, "viewer").await.err().unwrap();
    assert!(err.to_string().contains("timed out"), "{err}");
}

#[tokio::test(start_paused = true)]
async fn link_12_attach_handshake_times_out_when_host_silent() {
    let (viewer_io, mut host_io) = tokio::io::duplex(64 * 1024);
    let _sink = tokio::spawn(async move {
        let mut buf = [0u8; 256];
        while matches!(host_io.read(&mut buf).await, Ok(n) if n > 0) {}
    });

    let err = link::attach(viewer_io, 0, "viewer").await.err().unwrap();
    assert!(err.to_string().contains("timed out"), "{err}");
}

#[tokio::test(start_paused = true)]
async fn link_13_blackholed_send_window_on_input_breaks_within_silence_limit() {
    let host = MockHost::default();
    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let faults = FaultHandle::default();
    let _server = tokio::spawn(link::serve(host, "t1".into(), host_io));

    let mut lnk = link::attach(FaultyIo::new(viewer_io, faults.clone()), 0, "v1")
        .await
        .unwrap();
    faults.set_blackhole_writes(true);
    lnk.outgoing
        .send(Outgoing::Input {
            seq: 1,
            bytes: b"blocked".to_vec(),
        })
        .unwrap();

    let start = tokio::time::Instant::now();
    assert!(
        lnk.events.recv().await.is_none(),
        "link must terminate instead of freezing when send window is blackholed"
    );
    let elapsed = start.elapsed();
    assert!(
        elapsed <= Duration::from_millis(4500),
        "must close near SILENCE_LIMIT, took {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn link_14_blackholed_send_window_on_ping_breaks_within_silence_limit() {
    let host = MockHost::default();
    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let faults = FaultHandle::default();
    let _server = tokio::spawn(link::serve(host, "t1".into(), host_io));

    let mut lnk = link::attach(FaultyIo::new(viewer_io, faults.clone()), 0, "v1")
        .await
        .unwrap();
    faults.set_blackhole_writes(true);

    let start = tokio::time::Instant::now();
    assert!(lnk.events.recv().await.is_none());
    let elapsed = start.elapsed();
    assert!(
        elapsed <= Duration::from_millis(4500),
        "ping write must not freeze SILENCE_LIMIT, took {elapsed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn link_15_attach_breaks_when_host_stops_responding_to_pings() {
    let (viewer_io, mut host_io) = tokio::io::duplex(64 * 1024);
    let _silent = tokio::spawn(async move {
        let _ = read_raw_frame(&mut host_io).await; // ATTACH
        let _ = read_raw_frame(&mut host_io).await; // PING 0
        let _ = write_raw_frame(&mut host_io, 19, &0u64.to_be_bytes()).await;
        let mut sink = [0u8; 256];
        while matches!(host_io.read(&mut sink).await, Ok(n) if n > 0) {}
    });
    let mut lnk = link::attach(viewer_io, 0, "v1").await.unwrap();
    let start = tokio::time::Instant::now();
    assert!(lnk.events.recv().await.is_none());
    assert!(start.elapsed() >= Duration::from_millis(3500));
    assert!(start.elapsed() <= Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn link_16_serve_closes_when_viewer_goes_silent() {
    let host = MockHost::default();
    let (mut viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(link::serve(host, "t1".into(), host_io));

    let mut payload = 0u64.to_be_bytes().to_vec();
    payload.extend_from_slice(b"silent-viewer");
    write_raw_frame(&mut viewer_io, 1, &payload).await.unwrap();

    let start = tokio::time::Instant::now();
    server.await.unwrap();
    assert!(start.elapsed() >= Duration::from_secs(8));
    assert!(start.elapsed() <= Duration::from_secs(10));
}

#[tokio::test(start_paused = true)]
async fn link_17_attach_rejects_unexpected_frame_oversized_frame_and_mid_frame_eof() {
    // Unexpected handshake frame
    {
        let (viewer_io, mut host_io) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let _ = write_raw_frame(&mut host_io, 99, b"bogus").await;
        });
        assert!(link::attach(viewer_io, 0, "v1").await.is_err());
    }
    // Oversized frame length (> 16 MiB)
    {
        let (viewer_io, mut host_io) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let _ = host_io.write_u8(16).await;
            let _ = host_io.write_u32(17 * 1024 * 1024).await;
        });
        assert!(link::attach(viewer_io, 0, "v1").await.is_err());
    }
    // Mid-frame EOF
    {
        let (viewer_io, mut host_io) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            let _ = host_io.write_all(&[16, 0, 0, 0, 32, 0, 1, 2]).await;
            let _ = host_io.shutdown().await;
        });
        assert!(link::attach(viewer_io, 0, "v1").await.is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn link_18_replay_after_seq_and_immediate_exit_as_first_frame() {
    let host = MockHost::default();
    host.emit_data(b"old-1");
    host.emit_data(b"keep-2");
    host.emit_exit(7);

    let (viewer_io, host_io) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(link::serve(host.clone(), "t1".into(), host_io));
    let mut lnk = link::attach(viewer_io, 1, "v1").await.unwrap();

    let (seq, data) = decode_data(&lnk.events.recv().await.unwrap());
    assert_eq!((seq, data.as_slice()), (2, b"keep-2".as_slice()));
    assert!(matches!(
        lnk.events.recv().await,
        Some(TerminalEvent::Exit { seq: 3, exit_code: 7, .. })
    ));
    assert!(lnk.events.recv().await.is_none());
    server.await.unwrap();

    // Now attach right before Exit so Exit is the very first frame read in attach().
    let (viewer_io2, host_io2) = tokio::io::duplex(64 * 1024);
    let server2 = tokio::spawn(link::serve(host, "t1".into(), host_io2));
    let mut lnk2 = link::attach(viewer_io2, 2, "v2").await.unwrap();
    assert!(matches!(
        lnk2.events.recv().await,
        Some(TerminalEvent::Exit { seq: 3, exit_code: 7, .. })
    ));
    assert!(lnk2.events.recv().await.is_none());
    server2.await.unwrap();
}

// ============================================================================
// Part 2: RemoteTerminals deterministic TermLinkRig orchestration & faults
// ============================================================================

#[tokio::test(start_paused = true)]
async fn rig_19_initial_direct_attach_preserves_host_replies_false() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.default_serve.store(true, Ordering::SeqCst);

    let (_stream, path) = rig.subscribe(0, false).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);
    let subs = rig.host.subs();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].via, "direct");
    assert!(!subs[0].host_replies);
}

#[tokio::test(start_paused = true)]
async fn rig_20_relay_to_direct_upgrade_preserves_host_replies_false() {
    let rig = TermLinkRig::new();
    rig.direct.push_plan(OpenPlan::Fail("not ready yet"));

    let (_stream, mut path) = rig.subscribe(0, false).await;
    assert_eq!(*path.borrow(), TerminalPath::Relay);

    rig.direct.default_serve.store(true, Ordering::SeqCst);
    rig.direct.notify_changed();
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();

    let subs = rig.host.subs();
    assert_eq!(subs.len(), 2);
    assert_eq!(subs[0].via, "relay");
    assert!(!subs[0].host_replies);
    assert_eq!(subs[1].via, "direct");
    assert!(
        !subs[1].host_replies,
        "upgrade from relay to direct must preserve host_replies=false"
    );
}

#[tokio::test(start_paused = true)]
async fn rig_21_direct_to_relay_fallback_preserves_host_replies_false() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::Serve(FaultHandle::default()));

    let (_stream, mut path) = rig.subscribe(0, false).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    rig.direct.cut_all();
    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();

    let subs = rig.host.subs();
    assert_eq!(subs.len(), 2);
    assert_eq!(subs[0].via, "direct");
    assert!(!subs[0].host_replies);
    assert_eq!(subs[1].via, "relay");
    assert!(!subs[1].host_replies);
}

#[tokio::test(start_paused = true)]
async fn rig_22_failed_attach_during_relay_retries_with_backoff_not_pending_forever() {
    let rig = TermLinkRig::new();
    // First 2 direct opens succeed at transport level, then FAIL during link::attach()!
    rig.direct.push_plan(OpenPlan::ErrorFrame("transient attach err 1"));
    rig.direct.push_plan(OpenPlan::MidFrameEof);
    rig.direct.push_plan(OpenPlan::Serve(FaultHandle::default()));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Relay);

    // Let first attach fail, wait backoff (15s), second attach fails, wait backoff (30s), third succeeds!
    tokio::time::timeout(
        Duration::from_secs(60),
        path.wait_for(|p| *p == TerminalPath::Direct),
    )
    .await
    .expect("must retry upgrade after failed attach instead of sticking at pending() forever")
    .unwrap();
    assert_eq!(rig.direct.open_attempts.load(Ordering::SeqCst), 3);
}

#[tokio::test(start_paused = true)]
async fn rig_23_direct_changed_wakes_upgrade_backoff_immediately_after_attach_failure() {
    let rig = TermLinkRig::new();
    rig.direct.push_plan(OpenPlan::ErrorFrame("attach failed"));
    rig.direct.push_plan(OpenPlan::Serve(FaultHandle::default()));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Relay);

    // Let first attach attempt fail and enter 15s backoff sleep.
    settle(16).await;
    assert_eq!(rig.direct.open_attempts.load(Ordering::SeqCst), 1);

    let start = tokio::time::Instant::now();
    rig.direct.notify_changed();
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "Direct::changed() must wake retry immediately without waiting 15s"
    );
}

#[tokio::test(start_paused = true)]
async fn rig_24_direct_changed_interrupts_stalled_attach_and_retries_immediately() {
    let rig = TermLinkRig::new();
    // First open hands back a blackholed handshake stream (would normally wait 10s ATTACH_TIMEOUT).
    rig.direct.push_plan(OpenPlan::BlackholeHandshake);
    rig.direct.push_plan(OpenPlan::Serve(FaultHandle::default()));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Relay);

    // Advance 500ms so attempt #1 is mid-attach.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.direct.open_attempts.load(Ordering::SeqCst), 1);
    assert_eq!(*path.borrow(), TerminalPath::Relay);

    // Fire Direct::changed() — must cancel stalled attach and immediately succeed on attempt #2!
    let before = tokio::time::Instant::now();
    rig.direct.notify_changed();
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();
    assert!(
        before.elapsed() < Duration::from_secs(1),
        "Direct::changed() must interrupt stalled attach immediately, took {:?}",
        before.elapsed()
    );
    assert_eq!(rig.direct.open_attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn rig_25_relay_stream_drains_continuously_while_direct_attach_stalls() {
    let rig = TermLinkRig::new();
    // Attach takes 6s before responding (within 10s ATTACH_TIMEOUT).
    rig.direct.push_plan(OpenPlan::SlowServe(Duration::from_secs(6)));

    let (mut stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Relay);
    settle(10).await;

    // While attach is stalled for 6s, relay events emitted every 500ms MUST arrive immediately!
    for i in 1..=5u64 {
        let label = format!("chunk-{i}");
        let sent_at = tokio::time::Instant::now();
        rig.host.emit_data(label.as_bytes());
        let ev = tokio::time::timeout(Duration::from_millis(100), recv_event(&mut stream))
            .await
            .expect("relay event must NOT be blocked by in-flight direct attach");
        let (seq, data) = decode_data(&ev);
        assert_eq!(seq, i);
        assert_eq!(data, label.as_bytes());
        assert!(sent_at.elapsed() < Duration::from_millis(50));
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    // And once the 6s attach finishes, it upgrades seamlessly without losing or duplicating seq 1..=5.
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();
    rig.host.emit_data(b"after-upgrade");
    let (seq, data) = decode_data(&recv_event(&mut stream).await);
    assert_eq!((seq, data.as_slice()), (6, b"after-upgrade".as_slice()));
}

#[tokio::test(start_paused = true)]
async fn rig_26_blackholed_direct_write_window_fails_over_and_replays_input() {
    let rig = TermLinkRig::new();
    rig.host.set_echo(true);
    let faults = FaultHandle::default();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::Serve(faults.clone()));

    let (mut stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    faults.set_blackhole_writes(true);
    rig.send(Write::Input(b"after-blackhole".to_vec())).unwrap();

    // Must NOT freeze: breaks within SILENCE_LIMIT, falls back to relay, replays input once.
    tokio::time::timeout(
        Duration::from_secs(6),
        path.wait_for(|p| *p == TerminalPath::Relay),
    )
    .await
    .expect("blackholed write window must fail over to relay")
    .unwrap();

    let (seq, data) = decode_data(&recv_event(&mut stream).await);
    assert_eq!((seq, data.as_slice()), (1, b"after-blackhole".as_slice()));
    assert_eq!(
        rig.host.ops(),
        vec![HostOp::Input {
            via: "relay",
            client: rig.host.ops()[0].clone_client(),
            seq: 1,
            bytes: b"after-blackhole".to_vec(),
        }]
    );
}

impl HostOp {
    fn clone_client(&self) -> String {
        match self {
            HostOp::Input { client, .. } => client.clone(),
            HostOp::Resize { .. } => String::new(),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn rig_27_resize_sent_on_dying_direct_link_is_replayed_on_relay_fallback() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::SilentAfterPong);

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    // Send resize onto the silent/dying direct link.
    rig.send(Write::Resize { cols: 132, rows: 43 }).unwrap();

    // Link dies after SILENCE_LIMIT -> falls back to relay -> MUST replay Resize(132, 43)!
    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    settle(20).await;

    assert_eq!(
        rig.host.ops(),
        vec![HostOp::Resize {
            via: "relay",
            cols: 132,
            rows: 43
        }]
    );
}

#[tokio::test(start_paused = true)]
async fn rig_28_input_and_resize_preserve_exact_order_across_direct_to_relay() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::SilentAfterPong);

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    rig.send(Write::Input(b"first".to_vec())).unwrap();
    rig.send(Write::Resize { cols: 100, rows: 30 }).unwrap();
    rig.send(Write::Input(b"second".to_vec())).unwrap();

    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    settle(30).await;

    let ops = rig.host.ops();
    assert_eq!(ops.len(), 3, "got {ops:?}");
    assert!(matches!(&ops[0], HostOp::Input { via: "relay", seq: 1, bytes, .. } if bytes == b"first"));
    assert_eq!(
        ops[1],
        HostOp::Resize {
            via: "relay",
            cols: 100,
            rows: 30
        }
    );
    assert!(matches!(&ops[2], HostOp::Input { via: "relay", seq: 2, bytes, .. } if bytes == b"second"));
}

#[tokio::test(start_paused = true)]
async fn rig_29_input_between_direct_detach_and_relay_resume_does_not_overtake_unacked() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::SilentAfterPong);
    let gate = Arc::new(tokio::sync::Notify::new());
    rig.relay.set_subscribe_gate(Some(gate.clone()));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    // Send seq=1 on dying direct link.
    rig.send(Write::Input(b"one".to_vec())).unwrap();

    // Advance past SILENCE_LIMIT so direct detaches and Pump blocks inside relay_subscribe(gate).
    tokio::time::sleep(Duration::from_secs(5)).await;
    settle(20).await;
    assert!(
        !rig.hub.direct_attached("host", "term-1"),
        "direct writer must be detached while relay_subscribe is in flight"
    );

    // User types seq=2 DURING the window between direct detach and relay resume!
    rig.send(Write::Input(b"two".to_vec())).unwrap();
    settle(20).await;

    // Release relay_subscribe.
    rig.relay.set_subscribe_gate(None);
    gate.notify_waiters();
    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    settle(20).await;

    let ops = rig.host.ops();
    assert_eq!(ops.len(), 2, "both seq=1 and seq=2 must be applied: {ops:?}");
    assert!(matches!(&ops[0], HostOp::Input { seq: 1, bytes, .. } if bytes == b"one"));
    assert!(matches!(&ops[1], HostOp::Input { seq: 2, bytes, .. } if bytes == b"two"));
}

#[tokio::test(start_paused = true)]
async fn rig_30_in_flight_relay_writes_not_overtaken_by_direct_upgrade() {
    let rig = TermLinkRig::new();
    rig.relay.set_call_delay(Duration::from_millis(500));
    rig.direct.push_plan(OpenPlan::Fail("wait"));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Relay);

    // Enqueue Input(1), Resize(90, 25), Input(2) on slow relay.
    rig.send(Write::Input(b"one".to_vec())).unwrap();
    rig.send(Write::Resize { cols: 90, rows: 25 }).unwrap();
    rig.send(Write::Input(b"two".to_vec())).unwrap();
    settle(10).await;

    // Immediately upgrade to direct while relay calls are STILL in flight!
    rig.direct.default_serve.store(true, Ordering::SeqCst);
    rig.direct.notify_changed();
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();

    // Send Input(3) while relay still draining -> must ALSO stay behind 1, Resize, 2!
    rig.send(Write::Input(b"three".to_vec())).unwrap();

    // Let all slow relay calls finish.
    tokio::time::sleep(Duration::from_secs(3)).await;
    settle(20).await;

    // Now relay_pending == 0 -> Input(4) must ride Direct!
    rig.send(Write::Input(b"four".to_vec())).unwrap();
    settle(20).await;

    let ops = rig.host.ops();
    assert_eq!(ops.len(), 5, "exact order across relay->direct handoff: {ops:?}");
    assert!(matches!(&ops[0], HostOp::Input { via: "relay", seq: 1, bytes, .. } if bytes == b"one"));
    assert_eq!(
        ops[1],
        HostOp::Resize {
            via: "relay",
            cols: 90,
            rows: 25
        }
    );
    assert!(matches!(&ops[2], HostOp::Input { via: "relay", seq: 2, bytes, .. } if bytes == b"two"));
    assert!(matches!(&ops[3], HostOp::Input { via: "relay", seq: 3, bytes, .. } if bytes == b"three"));
    assert!(matches!(&ops[4], HostOp::Input { via: "direct", seq: 4, bytes, .. } if bytes == b"four"));
}

#[tokio::test(start_paused = true)]
async fn rig_31_consecutive_resizes_coalesce_while_interleaved_input_stays_ordered() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::SilentAfterPong);

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    rig.send(Write::Resize { cols: 80, rows: 24 }).unwrap();
    rig.send(Write::Resize { cols: 100, rows: 30 }).unwrap();
    rig.send(Write::Resize { cols: 120, rows: 40 }).unwrap();
    rig.send(Write::Input(b"cmd".to_vec())).unwrap();
    rig.send(Write::Resize { cols: 140, rows: 50 }).unwrap();
    rig.send(Write::Resize { cols: 160, rows: 60 }).unwrap();

    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    settle(30).await;

    let ops = rig.host.ops();
    assert_eq!(ops.len(), 3, "coalesced resizes + interleaved input: {ops:?}");
    assert_eq!(
        ops[0],
        HostOp::Resize {
            via: "relay",
            cols: 120,
            rows: 40
        }
    );
    assert!(matches!(&ops[1], HostOp::Input { seq: 1, bytes, .. } if bytes == b"cmd"));
    assert_eq!(
        ops[2],
        HostOp::Resize {
            via: "relay",
            cols: 160,
            rows: 60
        }
    );
}

#[tokio::test(start_paused = true)]
async fn rig_32_relay_exhausted_write_hands_off_to_direct_without_loss() {
    let rig = TermLinkRig::new();
    // Fail ALL 6 relay attempts for the first write!
    rig.relay.fail_transport_calls.store(6, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::Fail("not yet"));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Relay);

    rig.send(Write::Input(b"precious".to_vec())).unwrap();
    // Upgrade to direct while relay is retrying.
    rig.direct.default_serve.store(true, Ordering::SeqCst);
    rig.direct.notify_changed();
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();

    // Advance time past all 6 relay retry backoffs (~10s).
    tokio::time::sleep(Duration::from_secs(15)).await;
    settle(20).await;

    // Once relay exhausts retries and relay_pending hits 0, "precious" MUST hand off to Direct!
    let ops = rig.host.ops();
    assert_eq!(ops.len(), 1, "failed relay write must replay onto direct: {ops:?}");
    assert!(matches!(&ops[0], HostOp::Input { via: "direct", seq: 1, bytes, .. } if bytes == b"precious"));
}

#[tokio::test(start_paused = true)]
async fn rig_33_relay_refused_write_retires_cleanly_without_replaying_forever() {
    let rig = TermLinkRig::new();
    rig.relay.refuse_calls.store(1, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::Fail("not yet"));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    rig.send(Write::Input(b"refused-1".to_vec())).unwrap();
    rig.send(Write::Input(b"accepted-2".to_vec())).unwrap();
    settle(20).await;

    // Now upgrade to direct — refused-1 must NOT be replayed onto direct!
    rig.direct.default_serve.store(true, Ordering::SeqCst);
    rig.direct.notify_changed();
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();
    settle(20).await;

    let ops = rig.host.ops();
    assert_eq!(ops.len(), 1, "refused write must be retired: {ops:?}");
    assert!(matches!(&ops[0], HostOp::Input { via: "relay", seq: 2, bytes, .. } if bytes == b"accepted-2"));
}

#[tokio::test(start_paused = true)]
async fn rig_34_unacked_cap_evicts_oldest_input_while_preserving_resize() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::SilentAfterPong);

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    rig.send(Write::Resize { cols: 111, rows: 33 }).unwrap();
    // Push 3 x 128 KiB inputs (> 256 KiB MAX_UNACKED_BYTES) so seq=1 is evicted.
    rig.send(Write::Input(vec![b'a'; 128 * 1024])).unwrap();
    rig.send(Write::Input(vec![b'b'; 128 * 1024])).unwrap();
    rig.send(Write::Input(vec![b'c'; 128 * 1024])).unwrap();

    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    settle(40).await;

    let ops = rig.host.ops();
    assert!(
        ops.iter().any(|op| matches!(
            op,
            HostOp::Resize {
                cols: 111,
                rows: 33,
                ..
            }
        )),
        "resize must survive unacked input byte-cap eviction"
    );
    assert!(
        ops.iter().any(|op| matches!(op, HostOp::Input { seq: 3, .. })),
        "latest input must survive eviction"
    );
    assert!(
        !ops.iter().any(|op| matches!(op, HostOp::Input { seq: 1, .. })),
        "oldest input exceeding 256 KiB cap should be evicted"
    );
}

#[tokio::test(start_paused = true)]
async fn rig_35_duplicate_and_out_of_order_events_deduplicated_across_transitions() {
    let rig = TermLinkRig::new();
    rig.direct.push_plan(OpenPlan::Fail("start on relay"));

    let (mut stream, mut path) = rig.subscribe(0, true).await;
    rig.host.emit_data(b"one");
    rig.host.emit_data(b"two");
    // Inject duplicate seq=1 and seq=2 on the relay stream.
    rig.host.emit_raw_to_subscribers(TerminalEvent::Data {
        seq: 1,
        data: BASE64.encode(b"dup-one"),
    });
    rig.host.emit_raw_to_subscribers(TerminalEvent::Data {
        seq: 2,
        data: BASE64.encode(b"dup-two"),
    });
    rig.host.emit_data(b"three");

    assert_eq!(decode_data(&recv_event(&mut stream).await), (1, b"one".to_vec()));
    assert_eq!(decode_data(&recv_event(&mut stream).await), (2, b"two".to_vec()));
    assert_eq!(decode_data(&recv_event(&mut stream).await), (3, b"three".to_vec()));

    // Upgrade to direct, emit seq 4, then cut direct to relay, emit seq 5.
    rig.direct.default_serve.store(true, Ordering::SeqCst);
    rig.direct.notify_changed();
    path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();
    rig.host.emit_data(b"four");
    assert_eq!(decode_data(&recv_event(&mut stream).await), (4, b"four".to_vec()));

    rig.direct.default_serve.store(false, Ordering::SeqCst);
    rig.direct.cut_all();
    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    rig.host.emit_data(b"five");
    assert_eq!(decode_data(&recv_event(&mut stream).await), (5, b"five".to_vec()));
}

#[tokio::test(start_paused = true)]
async fn rig_36_exit_event_ends_terminal_and_rejects_subsequent_writes() {
    let rig = TermLinkRig::new();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.default_serve.store(true, Ordering::SeqCst);

    let (mut stream, _path) = rig.subscribe(0, true).await;
    rig.host.emit_data(b"bye");
    rig.host.emit_exit(42);

    assert_eq!(decode_data(&recv_event(&mut stream).await), (1, b"bye".to_vec()));
    assert!(matches!(
        recv_event(&mut stream).await,
        TerminalEvent::Exit { seq: 2, exit_code: 42, .. }
    ));
    assert!(stream.next().await.is_none());

    let err = rig.send(Write::Input(b"late".to_vec())).unwrap_err();
    assert!(matches!(err, RpcError::Failed(_)), "{err:?}");
    let err2 = rig.send(Write::Resize { cols: 80, rows: 24 }).unwrap_err();
    assert!(matches!(err2, RpcError::Failed(_)), "{err2:?}");
}

#[tokio::test(start_paused = true)]
async fn rig_37_throttled_direct_link_delivers_all_events_and_inputs_cleanly() {
    let rig = TermLinkRig::new();
    rig.host.set_echo(true);
    let faults = FaultHandle::default();
    faults.set_write_delay(Some(Duration::from_millis(80)));
    faults.set_read_delay(Some(Duration::from_millis(80)));
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::Serve(faults));

    let (mut stream, path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    for i in 1..=5u8 {
        rig.send(Write::Input(vec![b'a' + i])).unwrap();
    }
    let mut got = Vec::new();
    for expected_seq in 1..=5u64 {
        let (seq, data) = decode_data(&recv_event(&mut stream).await);
        assert_eq!(seq, expected_seq);
        got.extend_from_slice(&data);
    }
    assert_eq!(got, b"bcdef");
    assert_eq!(rig.relay.call_count.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn rig_38_multiple_direct_relay_flip_flops_preserve_order_and_zero_loss() {
    let rig = TermLinkRig::new();
    rig.host.set_echo(true);
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.default_serve.store(true, Ordering::SeqCst);

    let (mut stream, mut path) = rig.subscribe(0, true).await;
    let mut expected_text = Vec::new();
    let mut next_seq = 1u64;

    for round in 0..4u8 {
        assert_eq!(*path.borrow(), TerminalPath::Direct);
        let msg = format!("D{round}");
        rig.send(Write::Input(msg.as_bytes().to_vec())).unwrap();
        expected_text.extend_from_slice(msg.as_bytes());
        let (seq, data) = decode_data(&recv_event(&mut stream).await);
        assert_eq!(seq, next_seq);
        assert_eq!(data, msg.as_bytes());
        next_seq += 1;

        // Cut direct -> falls back to relay.
        rig.direct.default_serve.store(false, Ordering::SeqCst);
        rig.direct.cut_all();
        path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();

        let rmsg = format!("R{round}");
        rig.send(Write::Input(rmsg.as_bytes().to_vec())).unwrap();
        expected_text.extend_from_slice(rmsg.as_bytes());
        let (seq, data) = decode_data(&recv_event(&mut stream).await);
        assert_eq!(seq, next_seq);
        assert_eq!(data, rmsg.as_bytes());
        next_seq += 1;

        // Restore direct -> notify_changed -> upgrades cleanly.
        rig.direct.default_serve.store(true, Ordering::SeqCst);
        rig.direct.notify_changed();
        path.wait_for(|p| *p == TerminalPath::Direct).await.unwrap();
    }

    let applied_bytes: Vec<u8> = rig
        .host
        .ops()
        .into_iter()
        .filter_map(|op| match op {
            HostOp::Input { bytes, .. } => Some(bytes),
            HostOp::Resize { .. } => None,
        })
        .flatten()
        .collect();
    assert_eq!(applied_bytes, expected_text);
}

#[tokio::test(start_paused = true)]
async fn rig_39_mid_stream_write_limit_cut_triggers_clean_failover() {
    let rig = TermLinkRig::new();
    rig.host.set_echo(true);
    let faults = FaultHandle::default();
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::Serve(faults.clone()));

    let (mut stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    // Cut the write stream mid-frame after 3 bytes of the next INPUT frame.
    faults.fail_after_write_bytes(3);
    rig.send(Write::Input(b"mid-cut-payload".to_vec())).unwrap();

    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    let (seq, data) = decode_data(&recv_event(&mut stream).await);
    assert_eq!((seq, data.as_slice()), (1, b"mid-cut-payload".as_slice()));
}

#[tokio::test(start_paused = true)]
async fn rig_40_failed_write_on_direct_not_acked_and_replayed_after_failover() {
    let rig = TermLinkRig::new();
    rig.host.fail_next_writes(1);
    rig.direct.ready.store(true, Ordering::SeqCst);
    rig.direct.push_plan(OpenPlan::Serve(FaultHandle::default()));

    let (_stream, mut path) = rig.subscribe(0, true).await;
    assert_eq!(*path.borrow(), TerminalPath::Direct);

    // First write fails on host (serve() MUST NOT ACK it!).
    rig.send(Write::Input(b"retry-me".to_vec())).unwrap();
    settle(20).await;
    assert!(rig.host.ops().is_empty(), "host rejected first attempt");

    // Now direct link dies -> failover to relay -> because seq=1 was NEVER ACKed,
    // RemoteTerminals replays seq=1 over relay and it now succeeds!
    rig.direct.cut_all();
    path.wait_for(|p| *p == TerminalPath::Relay).await.unwrap();
    settle(20).await;

    let ops = rig.host.ops();
    assert_eq!(ops.len(), 1, "unacked failed direct write must replay on failover: {ops:?}");
    assert!(matches!(&ops[0], HostOp::Input { via: "relay", seq: 1, bytes, .. } if bytes == b"retry-me"));
}
