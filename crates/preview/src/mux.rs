use std::{
    collections::HashMap,
    io,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU32, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::{Semaphore, mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

const CHUNK: usize = 8192;
const WINDOW: usize = 65536;
const MAX_STREAMS: usize = 64;
const OPEN: u8 = 1;
const DATA: u8 = 2;
const END: u8 = 3;
const CANCEL: u8 = 4;
const WS_OPEN: u8 = 5;
const WS_DATA: u8 = 6;
const WS_CLOSE: u8 = 7;
const CREDIT: u8 = 8;
const READY: u8 = 9;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub type BoxIo = Box<dyn Io>;
#[async_trait::async_trait]
pub trait Connector: Send + Sync + 'static {
    async fn connect(&self, service: &str) -> anyhow::Result<BoxIo>;
    async fn connect_from(&self, peer: Option<&str>, service: &str) -> anyhow::Result<BoxIo> {
        let _ = peer;
        self.connect(service).await
    }
}

pub struct PeerScoped {
    peer: String,
    inner: Arc<dyn Connector>,
}
impl PeerScoped {
    pub fn new(peer: &str, inner: Arc<dyn Connector>) -> Self {
        Self {
            peer: peer.to_owned(),
            inner,
        }
    }
}
#[async_trait::async_trait]
impl Connector for PeerScoped {
    async fn connect(&self, service: &str) -> anyhow::Result<BoxIo> {
        self.inner.connect_from(Some(&self.peer), service).await
    }
}
#[async_trait::async_trait]
pub trait Transport: Send + Sync + 'static {
    async fn send(&self, bytes: &[u8]) -> anyhow::Result<()>;
    async fn receive(&self) -> anyhow::Result<Vec<u8>>;
}

pub struct SocketTransport<R, W> {
    read: tokio::sync::Mutex<R>,
    write: tokio::sync::Mutex<W>,
}
impl<R, W> SocketTransport<R, W> {
    pub fn new(read: R, write: W) -> Self {
        Self {
            read: tokio::sync::Mutex::new(read),
            write: tokio::sync::Mutex::new(write),
        }
    }
}
#[async_trait::async_trait]
impl<R: AsyncRead + Unpin + Send + 'static, W: AsyncWrite + Unpin + Send + 'static> Transport
    for SocketTransport<R, W>
{
    async fn send(&self, bytes: &[u8]) -> anyhow::Result<()> {
        let mut writer = self.write.lock().await;
        writer.write_u32(bytes.len() as u32).await?;
        writer.write_all(bytes).await?;
        Ok(())
    }
    async fn receive(&self) -> anyhow::Result<Vec<u8>> {
        let mut reader = self.read.lock().await;
        let size = reader.read_u32().await? as usize;
        anyhow::ensure!(
            (5..=CHUNK + 5).contains(&size),
            "invalid preview frame size"
        );
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes).await?;
        Ok(bytes)
    }
}
struct Frame {
    kind: u8,
    id: u32,
    data: Vec<u8>,
}
impl Frame {
    fn new(kind: u8, id: u32, data: Vec<u8>) -> Self {
        Self { kind, id, data }
    }
    fn encode(self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(5 + self.data.len());
        bytes.push(self.kind);
        bytes.extend(self.id.to_be_bytes());
        bytes.extend(self.data);
        bytes
    }
    fn decode(bytes: Vec<u8>) -> anyhow::Result<Self> {
        anyhow::ensure!(
            (5..=CHUNK + 5).contains(&bytes.len()),
            "invalid preview frame size"
        );
        Ok(Self {
            kind: bytes[0],
            id: u32::from_be_bytes(bytes[1..5].try_into()?),
            data: bytes[5..].to_vec(),
        })
    }
}
struct Slot {
    incoming: mpsc::Sender<Frame>,
    credit: Arc<Semaphore>,
    cancel: CancellationToken,
    ready: Mutex<Option<oneshot::Sender<bool>>>,
    receive_credit: AtomicUsize,
}
struct Inner {
    slots: Mutex<HashMap<u32, Arc<Slot>>>,
    /// Non-blocking prioritized queue for control frames (OPEN/WS_OPEN/READY/CREDIT/CANCEL)
    /// so SCTP or data-channel backpressure can never deadlock control/credit flow.
    control: mpsc::UnboundedSender<Frame>,
    /// Bounded queue for ordered stream payloads (DATA/WS_DATA/END/WS_CLOSE).
    data: mpsc::Sender<Frame>,
    ids: AtomicU32,
    parity: u32,
    stop: CancellationToken,
}
#[derive(Clone)]
pub struct Mux(Arc<Inner>);
impl Mux {
    pub fn start(
        transport: Arc<dyn Transport>,
        connector: Arc<dyn Connector>,
        initiator: bool,
        stop: CancellationToken,
    ) -> Self {
        let (control, mut control_rx) = mpsc::unbounded_channel::<Frame>();
        let (data, mut data_rx) = mpsc::channel::<Frame>(64);
        let parity = if initiator { 1 } else { 0 };
        let mux = Self(Arc::new(Inner {
            slots: Mutex::new(HashMap::new()),
            control,
            data,
            ids: AtomicU32::new(if initiator { 1 } else { 2 }),
            parity,
            stop,
        }));
        let writer = transport.clone();
        let cancel = mux.0.stop.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => {},
                _ = async {
                    loop {
                        let frame = tokio::select! {
                            biased;
                            frame = control_rx.recv() => match frame {
                                Some(frame) => frame,
                                None => break,
                            },
                            frame = data_rx.recv() => match frame {
                                Some(frame) => frame,
                                None => break,
                            },
                        };
                        if writer.send(&frame.encode()).await.is_err() {
                            break;
                        }
                    }
                } => {}
            }
            cancel.cancel();
        });
        let reader = mux.clone();
        tokio::spawn(async move {
            tokio::select! { _ = reader.0.stop.cancelled() => {}, _ = async {
                loop {
                    let frame = match transport.receive().await.and_then(Frame::decode) { Ok(f) => f, Err(_) => break };
                    if reader.dispatch(frame, &connector).await.is_err() { break; }
                }
            } => {} }
            reader.close();
        });
        mux
    }
    pub fn close(&self) {
        self.0.stop.cancel();
        for (_, slot) in lock(&self.0.slots).drain() {
            slot.cancel.cancel();
        }
    }
    pub async fn closed(&self) {
        self.0.stop.cancelled().await;
    }
    pub fn is_closed(&self) -> bool {
        self.0.stop.is_cancelled()
    }
    pub fn stream_count(&self) -> usize {
        lock(&self.0.slots).len()
    }
    fn send_control(&self, frame: Frame) -> anyhow::Result<()> {
        anyhow::ensure!(!self.0.stop.is_cancelled(), "preview connection closed");
        self.0
            .control
            .send(frame)
            .map_err(|_| anyhow::anyhow!("preview connection closed"))
    }
    async fn send_data(&self, frame: Frame) -> anyhow::Result<()> {
        tokio::select! {
            _ = self.0.stop.cancelled() => anyhow::bail!("preview connection closed"),
            result = self.0.data.send(frame) => {
                result.map_err(|_| anyhow::anyhow!("preview connection closed"))
            }
        }
    }
    fn stream(
        &self,
        id: u32,
        websocket: bool,
    ) -> anyhow::Result<(Stream, oneshot::Receiver<bool>)> {
        let mut slots = lock(&self.0.slots);
        anyhow::ensure!(!self.0.stop.is_cancelled(), "preview connection closed");
        anyhow::ensure!(
            slots.len() < MAX_STREAMS && !slots.contains_key(&id),
            "preview stream limit reached"
        );
        let (app, bridge) = tokio::io::duplex(WINDOW);
        let (incoming, mut input) = mpsc::channel::<Frame>(WINDOW + 2);
        let (ready, result) = oneshot::channel();
        let slot = Arc::new(Slot {
            incoming,
            credit: Arc::new(Semaphore::new(WINDOW)),
            cancel: self.0.stop.child_token(),
            ready: Mutex::new(Some(ready)),
            receive_credit: AtomicUsize::new(WINDOW),
        });
        slots.insert(id, slot.clone());
        drop(slots);
        let mux = self.clone();
        let cancel = slot.cancel.clone();
        let app_cancel = cancel.clone();
        tokio::spawn(async move {
            let (mut read, mut write) = tokio::io::split(bridge);
            let sending = async {
                let mut bytes = vec![0; CHUNK];
                loop {
                    let length = read.read(&mut bytes).await?;
                    if length == 0 {
                        mux.send_data(Frame::new(
                            if websocket { WS_CLOSE } else { END },
                            id,
                            Vec::new(),
                        ))
                        .await?;
                        break;
                    }
                    let permit = slot.credit.acquire_many(length as u32).await?;
                    permit.forget();
                    mux.send_data(Frame::new(
                        if websocket { WS_DATA } else { DATA },
                        id,
                        bytes[..length].to_vec(),
                    ))
                    .await?;
                }
                anyhow::Ok(())
            };
            let receiving = async {
                while let Some(frame) = input.recv().await {
                    if matches!(frame.kind, END | WS_CLOSE) {
                        write.shutdown().await?;
                        return anyhow::Ok(());
                    }
                    write.write_all(&frame.data).await?;
                    slot.receive_credit
                        .fetch_add(frame.data.len(), Ordering::Release);
                    mux.send_control(Frame::new(
                        CREDIT,
                        id,
                        (frame.data.len() as u32).to_be_bytes().to_vec(),
                    ))?;
                }
                anyhow::bail!("preview stream closed")
            };
            let graceful = tokio::select! { _ = cancel.cancelled() => false, result = async { tokio::try_join!(sending, receiving) } => result.is_ok() };
            lock(&mux.0.slots).remove(&id);
            if !graceful {
                let _ = mux.send_control(Frame::new(CANCEL, id, Vec::new()));
            }
        });
        Ok((
            Stream {
                io: app,
                cancel: app_cancel,
                read_eof: false,
                write_closed: false,
            },
            result,
        ))
    }
    pub async fn open(&self, service: &str, websocket: bool) -> anyhow::Result<Stream> {
        anyhow::ensure!(
            !service.is_empty() && service.len() <= 128,
            "invalid preview service id"
        );
        let id = self.0.ids.fetch_add(2, Ordering::Relaxed);
        anyhow::ensure!(id < u32::MAX - 2, "preview stream ids exhausted");
        let (stream, ready) = self.stream(id, websocket)?;
        self.send_control(Frame::new(
            if websocket { WS_OPEN } else { OPEN },
            id,
            service.as_bytes().to_vec(),
        ))?;
        anyhow::ensure!(
            tokio::time::timeout(std::time::Duration::from_secs(10), ready).await??,
            "preview service unavailable"
        );
        Ok(stream)
    }
    async fn dispatch(&self, frame: Frame, connector: &Arc<dyn Connector>) -> anyhow::Result<()> {
        if matches!(frame.kind, OPEN | WS_OPEN) {
            anyhow::ensure!(
                frame.id != 0
                    && frame.id % 2 != self.0.parity
                    && (1..=128).contains(&frame.data.len()),
                "invalid preview OPEN"
            );
            let service = String::from_utf8(frame.data)?;
            let Ok((mut stream, _)) = self.stream(frame.id, frame.kind == WS_OPEN) else {
                return self.send_control(Frame::new(CANCEL, frame.id, Vec::new()));
            };
            let mux = self.clone();
            let connector = connector.clone();
            let id = frame.id;
            tokio::spawn(async move {
                let cancel = stream.cancel.clone();
                tokio::select! { _ = cancel.cancelled() => {}, _ = async {
                    if let Ok(Ok(mut socket)) = tokio::time::timeout(std::time::Duration::from_secs(5), connector.connect(&service)).await {
                        if mux.send_control(Frame::new(READY, id, Vec::new())).is_ok() {
                            let _ = tokio::io::copy_bidirectional(&mut stream, &mut socket).await;
                        }
                    }
                } => {} }
            });
            return Ok(());
        }
        let slot = lock(&self.0.slots).get(&frame.id).cloned();
        let Some(slot) = slot else {
            return Ok(());
        };
        match frame.kind {
            READY => {
                if let Some(ready) = lock(&slot.ready).take() {
                    let _ = ready.send(true);
                }
            }
            CANCEL => {
                slot.cancel.cancel();
                if let Some(ready) = lock(&slot.ready).take() {
                    let _ = ready.send(false);
                }
            }
            CREDIT => {
                let raw: [u8; 4] = frame
                    .data
                    .as_slice()
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid preview credit"))?;
                let count = u32::from_be_bytes(raw) as usize;
                anyhow::ensure!(
                    count > 0
                        && count <= WINDOW
                        && slot.credit.available_permits() + count <= WINDOW,
                    "invalid preview receive window"
                );
                slot.credit.add_permits(count);
            }
            DATA | WS_DATA | END | WS_CLOSE => {
                if matches!(frame.kind, DATA | WS_DATA) {
                    anyhow::ensure!(
                        !frame.data.is_empty()
                            && slot
                                .receive_credit
                                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                                    n.checked_sub(frame.data.len())
                                })
                                .is_ok(),
                        "preview receive window exceeded"
                    );
                }
                if slot.incoming.try_send(frame).is_err() {
                    slot.cancel.cancel();
                }
            }
            _ => anyhow::bail!("unknown preview frame"),
        }
        Ok(())
    }
}

pub struct Stream {
    io: DuplexStream,
    cancel: CancellationToken,
    read_eof: bool,
    write_closed: bool,
}
impl Drop for Stream {
    fn drop(&mut self) {
        if !(self.read_eof && self.write_closed) {
            self.cancel.cancel();
        }
    }
}
impl AsyncRead for Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let remaining = buf.remaining();
        let result = Pin::new(&mut self.io).poll_read(cx, buf);
        if matches!(result, Poll::Ready(Ok(()))) && remaining > 0 && buf.filled().len() == before {
            self.read_eof = true;
        }
        result
    }
}
impl AsyncWrite for Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.io).poll_shutdown(cx);
        if matches!(result, Poll::Ready(Ok(()))) {
            self.write_closed = true;
        }
        result
    }
}

pub fn local(connector: Arc<dyn Connector>, stop: CancellationToken) -> io::Result<Mux> {
    if stop.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "local preview stopped",
        ));
    }
    let _handle = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
    #[cfg(unix)]
    let (a, b) = tokio::net::UnixStream::pair()?;
    #[cfg(not(unix))]
    let (a, b) = tokio::io::duplex(WINDOW);
    let (ar, aw) = tokio::io::split(a);
    let (br, bw) = tokio::io::split(b);
    let client = Mux::start(
        Arc::new(SocketTransport::new(ar, aw)),
        connector.clone(),
        true,
        stop.child_token(),
    );
    Mux::start(
        Arc::new(SocketTransport::new(br, bw)),
        connector,
        false,
        stop.child_token(),
    );
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoopConnector;
    #[async_trait::async_trait]
    impl Connector for NoopConnector {
        async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
            anyhow::bail!("unused")
        }
    }

    #[test]
    fn local_returns_error_when_stop_is_already_cancelled() {
        let stop = CancellationToken::new();
        stop.cancel();
        let err = match local(Arc::new(NoopConnector), stop) {
            Ok(_) => panic!("expected error for cancelled token"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn local_returns_error_without_panicking_outside_runtime() {
        let stop = CancellationToken::new();
        assert!(local(Arc::new(NoopConnector), stop).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn local_returns_error_without_panicking_while_runtime_is_shutting_down() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let handle = rt.handle().clone();
        drop(rt);
        let _guard = handle.enter();
        let stop = CancellationToken::new();
        let err = match local(Arc::new(NoopConnector), stop) {
            Ok(_) => panic!("expected error while runtime is shut down"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), io::ErrorKind::Other);
    }

    struct ChannelTransport {
        tx: mpsc::Sender<Vec<u8>>,
        rx: tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
        send_gate: Option<Arc<tokio::sync::Notify>>,
        gate_armed: Arc<std::sync::atomic::AtomicBool>,
        sent_kinds: Arc<Mutex<Vec<u8>>>,
    }

    impl ChannelTransport {
        fn pair(capacity: usize) -> (Arc<Self>, Arc<Self>) {
            let (tx_a, rx_b) = mpsc::channel(capacity);
            let (tx_b, rx_a) = mpsc::channel(capacity);
            let a = Arc::new(Self {
                tx: tx_a,
                rx: tokio::sync::Mutex::new(rx_a),
                send_gate: None,
                gate_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                sent_kinds: Arc::new(Mutex::new(Vec::new())),
            });
            let b = Arc::new(Self {
                tx: tx_b,
                rx: tokio::sync::Mutex::new(rx_b),
                send_gate: None,
                gate_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                sent_kinds: Arc::new(Mutex::new(Vec::new())),
            });
            (a, b)
        }

        fn gated(
            tx: mpsc::Sender<Vec<u8>>,
            rx: mpsc::Receiver<Vec<u8>>,
            gate: Arc<tokio::sync::Notify>,
            armed: Arc<std::sync::atomic::AtomicBool>,
        ) -> Arc<Self> {
            Arc::new(Self {
                tx,
                rx: tokio::sync::Mutex::new(rx),
                send_gate: Some(gate),
                gate_armed: armed,
                sent_kinds: Arc::new(Mutex::new(Vec::new())),
            })
        }
    }

    #[async_trait::async_trait]
    impl Transport for ChannelTransport {
        async fn send(&self, bytes: &[u8]) -> anyhow::Result<()> {
            if let Some(gate) = &self.send_gate {
                while self.gate_armed.load(Ordering::SeqCst) {
                    gate.notified().await;
                }
            }
            if let Some(&kind) = bytes.first() {
                lock(&self.sent_kinds).push(kind);
            }
            self.tx
                .send(bytes.to_vec())
                .await
                .map_err(|_| anyhow::anyhow!("transport closed"))
        }

        async fn receive(&self) -> anyhow::Result<Vec<u8>> {
            self.rx
                .lock()
                .await
                .recv()
                .await
                .ok_or_else(|| anyhow::anyhow!("transport closed"))
        }
    }

    struct EchoConnector {
        seen_peers: Arc<Mutex<Vec<Option<String>>>>,
    }

    impl EchoConnector {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                seen_peers: Arc::new(Mutex::new(Vec::new())),
            })
        }
    }

    #[async_trait::async_trait]
    impl Connector for EchoConnector {
        async fn connect(&self, service: &str) -> anyhow::Result<BoxIo> {
            self.connect_from(None, service).await
        }

        async fn connect_from(&self, peer: Option<&str>, service: &str) -> anyhow::Result<BoxIo> {
            lock(&self.seen_peers).push(peer.map(str::to_owned));
            match service {
                "echo" => {
                    let (a, mut b) = tokio::io::duplex(WINDOW);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 8192];
                        loop {
                            match b.read(&mut buf).await {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    if b.write_all(&buf[..n]).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        let _ = b.shutdown().await;
                    });
                    Ok(Box::new(a))
                }
                "flood" => {
                    // Responder immediately blasts 256 KiB while simultaneously reading everything!
                    let (a, b) = tokio::io::duplex(WINDOW);
                    tokio::spawn(async move {
                        let (mut r, mut w) = tokio::io::split(b);
                        let payload = vec![0xAB; 256 * 1024];
                        let send = async move {
                            let _ = w.write_all(&payload).await;
                            let _ = w.shutdown().await;
                        };
                        let recv = async move {
                            let mut buf = [0u8; 8192];
                            while matches!(r.read(&mut buf).await, Ok(n) if n > 0) {}
                        };
                        tokio::join!(send, recv);
                    });
                    Ok(Box::new(a))
                }
                "hold" => {
                    // Holds open without reading or writing until cancelled.
                    let (a, b) = tokio::io::duplex(1024);
                    tokio::spawn(async move {
                        let _hold = b;
                        futures::future::pending::<()>().await;
                    });
                    Ok(Box::new(a))
                }
                _ => anyhow::bail!("unknown service {service}"),
            }
        }
    }

    fn mux_pair(capacity: usize, stop: &CancellationToken) -> (Mux, Mux, Arc<EchoConnector>) {
        let (ta, tb) = ChannelTransport::pair(capacity);
        let conn = EchoConnector::new();
        let a = Mux::start(ta, conn.clone(), true, stop.child_token());
        let b = Mux::start(tb, conn.clone(), false, stop.child_token());
        (a, b, conn)
    }

    #[tokio::test]
    async fn mux_01_open_round_trip_http_and_websocket_streams() {
        let stop = CancellationToken::new();
        let (a, b, _) = mux_pair(32, &stop);
        for ws in [false, true] {
            let mut s = a.open("echo", ws).await.unwrap();
            s.write_all(b"hello mux").await.unwrap();
            s.shutdown().await.unwrap();
            let mut out = Vec::new();
            s.read_to_end(&mut out).await.unwrap();
            assert_eq!(out, b"hello mux");
        }
        let mut s2 = b.open("echo", false).await.unwrap();
        s2.write_all(b"reverse").await.unwrap();
        s2.shutdown().await.unwrap();
        let mut out2 = Vec::new();
        s2.read_to_end(&mut out2).await.unwrap();
        assert_eq!(out2, b"reverse");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_02_bidirectional_backpressure_does_not_deadlock_control_or_credit() {
        // Tiny transport capacity (2 frames!) + 8 simultaneous bidirectional 256 KiB floods
        // would deadlock if CREDIT/CANCEL/READY shared the bounded data queue!
        let stop = CancellationToken::new();
        let (a, b, _) = mux_pair(2, &stop);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut handles = Vec::new();
            for side in [a.clone(), b.clone()] {
                for _ in 0..4 {
                    let mux = side.clone();
                    handles.push(tokio::spawn(async move {
                        let stream = mux.open("flood", false).await.unwrap();
                        let (mut r, mut w) = tokio::io::split(stream);
                        let send = async move {
                            w.write_all(&vec![0x55; 256 * 1024]).await.unwrap();
                            w.shutdown().await.unwrap();
                        };
                        let recv = async move {
                            let mut got = Vec::new();
                            r.read_to_end(&mut got).await.unwrap();
                            assert_eq!(got.len(), 256 * 1024);
                            assert!(got.iter().all(|&b| b == 0xAB));
                        };
                        tokio::join!(send, recv);
                    }));
                }
            }
            for h in handles {
                h.await.unwrap();
            }
        })
        .await
        .expect("bidirectional backpressure must never deadlock Mux");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_03_control_frames_prioritized_over_saturated_data_queue() {
        let stop = CancellationToken::new();
        let (tx_a, mut rx_b) = mpsc::channel(256);
        let (_tx_b, rx_a) = mpsc::channel(256);
        let gate = Arc::new(tokio::sync::Notify::new());
        let armed = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let transport = ChannelTransport::gated(tx_a, rx_a, gate.clone(), armed.clone());
        let mux = Mux::start(transport.clone(), EchoConnector::new(), true, stop.child_token());

        // Fill data queue with 20 DATA frames while transport send is paused by gate.
        for _ in 0..20 {
            mux.send_data(Frame::new(DATA, 1, vec![1; 64])).await.unwrap();
        }
        // Now enqueue a CREDIT and a CANCEL control frame — must be non-blocking AND jump ahead!
        mux.send_control(Frame::new(CREDIT, 1, 64u32.to_be_bytes().to_vec()))
            .unwrap();
        mux.send_control(Frame::new(CANCEL, 3, Vec::new())).unwrap();

        // Release gate and observe frame emission order on the wire.
        armed.store(false, Ordering::SeqCst);
        gate.notify_waiters();

        let mut kinds = Vec::new();
        for _ in 0..22 {
            let raw = tokio::time::timeout(std::time::Duration::from_secs(2), rx_b.recv())
                .await
                .unwrap()
                .unwrap();
            kinds.push(raw[0]);
        }
        let credit_pos = kinds.iter().position(|&k| k == CREDIT).unwrap();
        let cancel_pos = kinds.iter().position(|&k| k == CANCEL).unwrap();
        // At most 1 DATA frame could already have been dequeued into writer.send() before gate paused;
        // both control frames must precede the remaining queued DATA frames!
        assert!(credit_pos <= 2, "CREDIT must jump ahead of queued DATA: {kinds:?}");
        assert!(cancel_pos <= 3, "CANCEL must jump ahead of queued DATA: {kinds:?}");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_04_end_frame_never_overtakes_queued_data_frames() {
        let stop = CancellationToken::new();
        let (a, _b, _) = mux_pair(4, &stop);
        let s = a.open("echo", false).await.unwrap();
        let payload = vec![0x3C; 192 * 1024 + 13];
        let (mut r, mut w) = tokio::io::split(s);
        let expected = payload.clone();
        let send = async move {
            w.write_all(&payload).await.unwrap();
            w.shutdown().await.unwrap();
        };
        let recv = async move {
            let mut got = Vec::new();
            r.read_to_end(&mut got).await.unwrap();
            assert_eq!(got.len(), expected.len());
            assert_eq!(got, expected);
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(send, recv);
        })
        .await
        .expect("END must arrive strictly after all DATA frames");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_05_flow_control_window_enforces_backpressure_and_resumes_on_credit() {
        let stop = CancellationToken::new();
        let (tx_out, mut rx_out) = mpsc::channel(256);
        let (tx_in, rx_in) = mpsc::channel(256);
        let transport = Arc::new(ChannelTransport {
            tx: tx_out,
            rx: tokio::sync::Mutex::new(rx_in),
            send_gate: None,
            gate_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sent_kinds: Arc::new(Mutex::new(Vec::new())),
        });
        let mux = Mux::start(transport, EchoConnector::new(), true, stop.child_token());

        let open_task = tokio::spawn({
            let mux = mux.clone();
            async move { mux.open("echo", false).await.unwrap() }
        });
        let open_frame = Frame::decode(rx_out.recv().await.unwrap()).unwrap();
        assert_eq!(open_frame.kind, OPEN);
        tx_in
            .send(Frame::new(READY, open_frame.id, Vec::new()).encode())
            .await
            .unwrap();
        let mut stream = open_task.await.unwrap();

        // Write WINDOW + 2*CHUNK bytes; only WINDOW bytes should be sent before CREDIT arrives.
        let writer = tokio::spawn(async move {
            stream.write_all(&vec![9u8; WINDOW + 2 * CHUNK]).await.unwrap();
            stream
        });

        let mut received = 0usize;
        while received < WINDOW {
            let f = Frame::decode(rx_out.recv().await.unwrap()).unwrap();
            assert_eq!(f.kind, DATA);
            received += f.data.len();
        }
        assert_eq!(received, WINDOW);
        // No more DATA may be sent while credit is 0!
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(40), rx_out.recv())
                .await
                .is_err(),
            "sender must stall once WINDOW credit is exhausted"
        );

        // Grant CREDIT for 2*CHUNK -> sender immediately emits remaining bytes.
        tx_in
            .send(Frame::new(CREDIT, open_frame.id, ((2 * CHUNK) as u32).to_be_bytes().to_vec()).encode())
            .await
            .unwrap();
        let mut more = 0usize;
        while more < 2 * CHUNK {
            let f = Frame::decode(rx_out.recv().await.unwrap()).unwrap();
            assert_eq!(f.kind, DATA);
            more += f.data.len();
        }
        assert_eq!(more, 2 * CHUNK);
        let _stream = writer.await.unwrap();
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_06_invalid_credit_zero_or_overflow_closes_mux() {
        for bad_credit in [
            Vec::new(),                              // wrong length
            0u32.to_be_bytes().to_vec(),             // zero credit
            ((WINDOW + 1) as u32).to_be_bytes().to_vec(), // overflow WINDOW
        ] {
            let stop = CancellationToken::new();
            let (tx_out, mut rx_out) = mpsc::channel(32);
            let (tx_in, rx_in) = mpsc::channel(32);
            let transport = Arc::new(ChannelTransport {
                tx: tx_out,
                rx: tokio::sync::Mutex::new(rx_in),
                send_gate: None,
                gate_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                sent_kinds: Arc::new(Mutex::new(Vec::new())),
            });
            let mux = Mux::start(transport, EchoConnector::new(), true, stop.child_token());
            let open = tokio::spawn({
                let mux = mux.clone();
                async move { mux.open("echo", false).await }
            });
            let f = Frame::decode(rx_out.recv().await.unwrap()).unwrap();
            tx_in
                .send(Frame::new(CREDIT, f.id, bad_credit).encode())
                .await
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), mux.closed())
                .await
                .expect("invalid CREDIT must close mux");
            assert!(open.await.unwrap().is_err());
        }
    }

    #[tokio::test]
    async fn mux_07_receive_window_exceeded_closes_mux() {
        let stop = CancellationToken::new();
        let (tx_out, mut rx_out) = mpsc::channel(32);
        let (tx_in, rx_in) = mpsc::channel(32);
        let transport = Arc::new(ChannelTransport {
            tx: tx_out,
            rx: tokio::sync::Mutex::new(rx_in),
            send_gate: None,
            gate_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sent_kinds: Arc::new(Mutex::new(Vec::new())),
        });
        let mux = Mux::start(transport, EchoConnector::new(), false, stop.child_token());
        // Peer opens stream 1 to "hold" (which does not drain its duplex buffer).
        tx_in
            .send(Frame::new(OPEN, 1, b"hold".to_vec()).encode())
            .await
            .unwrap();
        let ready = Frame::decode(rx_out.recv().await.unwrap()).unwrap();
        assert_eq!(ready.kind, READY);
        // Blast more than WINDOW bytes without waiting for CREDIT -> protocol violation!
        for _ in 0..(WINDOW / CHUNK + 4) {
            let _ = tx_in.send(Frame::new(DATA, 1, vec![1; CHUNK]).encode()).await;
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), mux.closed())
            .await
            .expect("exceeding receive window must close mux");
    }

    #[tokio::test]
    async fn mux_08_invalid_open_parity_zero_id_or_oversized_service_closes_mux() {
        for bad_open in [
            Frame::new(OPEN, 0, b"echo".to_vec()),      // zero stream id
            Frame::new(OPEN, 1, b"echo".to_vec()),      // wrong parity for initiator=true
            Frame::new(OPEN, 2, Vec::new()),            // empty service name
            Frame::new(OPEN, 2, vec![b'a'; 129]),       // oversized service name
        ] {
            let stop = CancellationToken::new();
            let (tx_out, _rx_out) = mpsc::channel(32);
            let (tx_in, rx_in) = mpsc::channel(32);
            let transport = Arc::new(ChannelTransport {
                tx: tx_out,
                rx: tokio::sync::Mutex::new(rx_in),
                send_gate: None,
                gate_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                sent_kinds: Arc::new(Mutex::new(Vec::new())),
            });
            let mux = Mux::start(transport, EchoConnector::new(), true, stop.child_token());
            tx_in.send(bad_open.encode()).await.unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(2), mux.closed())
                .await
                .expect("invalid OPEN frame must close mux");
        }
    }

    #[tokio::test]
    async fn mux_09_max_streams_64_enforced_and_65th_remote_open_sends_cancel() {
        let stop = CancellationToken::new();
        let (a, b, _) = mux_pair(16, &stop);
        let mut streams = Vec::new();
        for _ in 0..MAX_STREAMS {
            streams.push(a.open("hold", false).await.unwrap());
        }
        assert_eq!(a.stream_count(), MAX_STREAMS);
        // 65th local open fails immediately with stream limit error.
        assert!(a.open("hold", false).await.is_err());
        // 65th remote open from b hits MAX_STREAMS on a, receives CANCEL cleanly without closing mux!
        assert!(b.open("hold", false).await.is_err());
        assert!(!a.is_closed() && !b.is_closed());
        drop(streams);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while a.stream_count() > 0 || b.stream_count() > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("dropping all streams frees all 64 slots");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_10_unknown_service_sends_cancel_and_open_returns_error() {
        let stop = CancellationToken::new();
        let (a, b, _) = mux_pair(16, &stop);
        assert!(a.open("does-not-exist", false).await.is_err());
        assert!(!a.is_closed() && !b.is_closed());
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while a.stream_count() > 0 || b.stream_count() > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rejected stream slot cleaned up");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_11_abrupt_stream_drop_sends_cancel_and_frees_both_sides() {
        let stop = CancellationToken::new();
        let (a, b, _) = mux_pair(16, &stop);
        let s = a.open("hold", false).await.unwrap();
        assert_eq!(a.stream_count(), 1);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while b.stream_count() != 1 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        drop(s);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while a.stream_count() != 0 || b.stream_count() != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("abrupt drop cancels remote peer slot");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_12_graceful_half_close_frees_slots_without_cancel() {
        let stop = CancellationToken::new();
        let (ta, tb) = ChannelTransport::pair(32);
        let conn = EchoConnector::new();
        let a = Mux::start(ta.clone(), conn.clone(), true, stop.child_token());
        let b = Mux::start(tb.clone(), conn, false, stop.child_token());
        let mut s = a.open("echo", false).await.unwrap();
        s.write_all(b"graceful").await.unwrap();
        s.shutdown().await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        assert_eq!(buf, b"graceful");
        drop(s);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while a.stream_count() != 0 || b.stream_count() != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            !lock(&ta.sent_kinds).contains(&CANCEL),
            "graceful stream teardown must not emit CANCEL"
        );
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_13_close_cancels_active_streams_and_rejects_new_opens() {
        let stop = CancellationToken::new();
        let (a, _b, _) = mux_pair(16, &stop);
        let mut s = a.open("hold", false).await.unwrap();
        a.close();
        assert!(a.is_closed());
        assert_eq!(a.stream_count(), 0);
        assert!(a.open("echo", false).await.is_err());
        let mut buf = [0u8; 8];
        let n = s.read(&mut buf).await.unwrap_or(0);
        assert_eq!(n, 0, "closed mux terminates active stream reads");
    }

    #[tokio::test]
    async fn mux_14_unknown_frame_kind_closes_mux() {
        let stop = CancellationToken::new();
        let (tx_out, mut rx_out) = mpsc::channel(32);
        let (tx_in, rx_in) = mpsc::channel(32);
        let transport = Arc::new(ChannelTransport {
            tx: tx_out,
            rx: tokio::sync::Mutex::new(rx_in),
            send_gate: None,
            gate_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sent_kinds: Arc::new(Mutex::new(Vec::new())),
        });
        let mux = Mux::start(transport, EchoConnector::new(), true, stop.child_token());
        let open = tokio::spawn({
            let mux = mux.clone();
            async move { mux.open("echo", false).await }
        });
        let f = Frame::decode(rx_out.recv().await.unwrap()).unwrap();
        tx_in.send(Frame::new(250, f.id, Vec::new()).encode()).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), mux.closed())
            .await
            .expect("unknown frame kind must close mux");
        assert!(open.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn mux_15_poisoned_slots_mutex_recovers_without_panicking() {
        let stop = CancellationToken::new();
        let (a, _b, _) = mux_pair(16, &stop);
        let inner = a.0.clone();
        let _ = std::thread::spawn(move || {
            let _guard = inner.slots.lock().unwrap();
            panic!("intentional mutex poison");
        })
        .join();
        assert!(a.0.slots.lock().is_err(), "mutex should now be poisoned");
        // All operations must recover cleanly without panicking!
        assert_eq!(a.stream_count(), 0);
        let mut s = a.open("echo", false).await.unwrap();
        s.write_all(b"still-alive").await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"still-alive");
        a.close();
    }

    #[tokio::test]
    async fn mux_16_concurrent_stress_32_bidirectional_streams_with_drops() {
        let stop = CancellationToken::new();
        let (a, b, _) = mux_pair(4, &stop);
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let mut tasks = Vec::new();
            for i in 0..32u8 {
                let mux = if i % 2 == 0 { a.clone() } else { b.clone() };
                tasks.push(tokio::spawn(async move {
                    if i % 5 == 0 {
                        // Abruptly dropped stream
                        let mut s = mux.open("hold", false).await.unwrap();
                        let _ = s.write_all(&vec![i; 4096]).await;
                        drop(s);
                        return;
                    }
                    let stream = mux.open("echo", i % 3 == 0).await.unwrap();
                    let (mut r, mut w) = tokio::io::split(stream);
                    let len = if i % 4 == 0 { 140 * 1024 + usize::from(i) } else { 4096 + usize::from(i) };
                    let expected = vec![i; len];
                    let send_buf = expected.clone();
                    let send = async move {
                        w.write_all(&send_buf).await.unwrap();
                        w.shutdown().await.unwrap();
                    };
                    let recv = async move {
                        let mut got = Vec::new();
                        r.read_to_end(&mut got).await.unwrap();
                        assert_eq!(got, expected);
                    };
                    tokio::join!(send, recv);
                }));
            }
            for t in tasks {
                t.await.unwrap();
            }
            while a.stream_count() != 0 || b.stream_count() != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("32-stream stress test stalled");
        stop.cancel();
    }

    #[tokio::test]
    async fn mux_17_peer_scoped_connector_passes_peer_id() {
        let stop = CancellationToken::new();
        let (ta, tb) = ChannelTransport::pair(16);
        let conn = EchoConnector::new();
        let a = Mux::start(ta, conn.clone(), true, stop.child_token());
        let _b = Mux::start(
            tb,
            Arc::new(PeerScoped::new("peer-xyz", conn.clone())),
            false,
            stop.child_token(),
        );
        let mut s = a.open("echo", false).await.unwrap();
        s.write_all(b"hi").await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"hi");
        assert_eq!(lock(&conn.seen_peers).as_slice(), &[Some("peer-xyz".into())]);
        stop.cancel();
    }
}
