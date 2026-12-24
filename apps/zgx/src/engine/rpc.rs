use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    future::Future,
    net::{SocketAddr, TcpStream},
    path::Path,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Poll, Waker},
    time::Duration,
};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum DialError {
    Refused,
    Unauthorized,
    Other(String),
}

pub fn read_token_file(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let token = raw.trim();
    (!token.is_empty()).then(|| token.to_string())
}

pub fn read_token(data_dir: &Path) -> Option<String> {
    read_token_file(&data_dir.join("ipc-token"))
}

pub fn read_token_or_file(data_dir: &Path, token_file: Option<&Path>) -> Option<String> {
    token_file
        .and_then(read_token_file)
        .or_else(|| read_token(data_dir))
}

#[allow(dead_code)]
pub fn ask_now(port: u16, data_dir: &Path, method: &str, params: Value, within: Duration) -> Option<Value> {
    ask_now_with_token(port, data_dir, None, method, params, within)
}

pub fn ask_now_with_token(
    port: u16,
    data_dir: &Path,
    token_file: Option<&Path>,
    method: &str,
    params: Value,
    within: Duration,
) -> Option<Value> {
    let until = std::time::Instant::now() + within;
    let token = read_token_or_file(data_dir, token_file);
    let mut socket = dial_within(port, token.as_deref(), within).ok()?;
    let request = json!({ "id": 1, "method": method, "params": params }).to_string();
    socket.send(tungstenite::Message::text(request)).ok()?;
    let answer = loop {
        let left = until.checked_duration_since(std::time::Instant::now())?;
        let _ = socket.get_mut().set_read_timeout(Some(left.max(Duration::from_millis(1))));
        let tungstenite::Message::Text(text) = socket.read().ok()? else { continue };
        let Ok(mut frame) = serde_json::from_str::<Value>(&text) else { continue };
        if frame.get("id").and_then(Value::as_u64) != Some(1) {
            continue;
        }
        if frame.get("err").is_some() || frame.get("done").is_some() {
            break None;
        }
        if let Some(item) = frame.get_mut("item") {
            break Some(item.take());
        }
        break frame.get_mut("ok").map(Value::take);
    };
    let _ = socket.close(None);
    let _ = socket.flush();
    answer
}

#[derive(Default)]
struct Inbox {
    frames: VecDeque<Value>,
    closed: Option<String>,
    waker: Option<Waker>,
}

enum Pop {
    Frame(Value),
    Empty,
    Closed(String),
}

#[derive(Clone)]
struct Frames(Arc<Mutex<Inbox>>);

impl Frames {
    fn push(&self, frame: Option<Value>, closed: Option<String>) {
        let waker = {
            let mut inbox = self.0.lock().unwrap();
            inbox.frames.extend(frame);
            if closed.is_some() {
                inbox.closed = closed;
            }
            inbox.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    fn pop_or_register(&self, waker: &Waker) -> Pop {
        let mut inbox = self.0.lock().unwrap();
        if let Some(frame) = inbox.frames.pop_front() {
            return Pop::Frame(frame);
        }
        if let Some(reason) = inbox.closed.clone() {
            return Pop::Closed(reason);
        }
        inbox.waker = Some(waker.clone());
        Pop::Empty
    }

    fn has_pending_or_register(&self, waker: &Waker) -> bool {
        let mut inbox = self.0.lock().unwrap();
        if !inbox.frames.is_empty() || inbox.closed.is_some() {
            true
        } else {
            inbox.waker = Some(waker.clone());
            false
        }
    }
}

type Socket = tungstenite::WebSocket<TcpStream>;

fn dial(port: u16, token: Option<&str>) -> Result<Socket, DialError> {
    dial_within(port, token, DIAL_TIMEOUT)
}

const LOOPBACK_CONNECT: Duration = Duration::from_millis(250);

fn dial_within(port: u16, token: Option<&str>, within: Duration) -> Result<Socket, DialError> {
    use tungstenite::client::IntoClientRequest;
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&address, within.min(LOOPBACK_CONNECT)).map_err(|error| match error.kind() {
        std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::TimedOut => DialError::Refused,
        _ => DialError::Other(error.to_string()),
    })?;
    let _ = stream.set_read_timeout(Some(within));
    let _ = stream.set_nodelay(true);
    let mut request = format!("ws://127.0.0.1:{port}")
        .into_client_request()
        .map_err(|error| DialError::Other(error.to_string()))?;
    if let Some(token) = token {
        let value = tungstenite::http::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| DialError::Unauthorized)?;
        request
            .headers_mut()
            .insert(tungstenite::http::header::AUTHORIZATION, value);
    }
    const LIMIT: usize = 256 << 20;
    let config = tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(LIMIT))
        .max_frame_size(Some(LIMIT));
    match tungstenite::client::client_with_config(request, stream, Some(config)) {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response)))
            if response.status().as_u16() == 401 =>
        {
            Err(DialError::Unauthorized)
        }
        Err(error) => Err(DialError::Other(error.to_string())),
    }
}

#[allow(dead_code)]
pub fn call_blocking(
    port: u16,
    data_dir: &Path,
    method: &str,
    params: Value,
    timeout: std::time::Duration,
) -> Result<Value, String> {
    call_blocking_with_token(port, data_dir, None, method, params, timeout)
}

pub fn call_blocking_with_token(
    port: u16,
    data_dir: &Path,
    token_file: Option<&Path>,
    method: &str,
    params: Value,
    timeout: std::time::Duration,
) -> Result<Value, String> {
    let token = read_token_or_file(data_dir, token_file);
    let mut socket = dial(port, token.as_deref()).map_err(|error| match error {
        DialError::Refused => "offline".to_string(),
        DialError::Unauthorized => "unauthorized".to_string(),
        DialError::Other(error) => error,
    })?;
    let _ = socket.get_mut().set_read_timeout(Some(timeout));
    let frame = serde_json::json!({ "id": 1, "method": method, "params": params });
    socket
        .send(tungstenite::Message::text(frame.to_string()))
        .map_err(|error| error.to_string())?;
    loop {
        match socket.read().map_err(|error| error.to_string())? {
            tungstenite::Message::Text(text) => {
                for line in text.lines() {
                    let Ok(frame) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    if frame["id"] != 1 {
                        continue;
                    }
                    if let Some(error) = frame["err"].as_str() {
                        return Err(error.to_string());
                    }
                    let _ = socket.close(None);
                    return Ok(frame["ok"].clone());
                }
            }
            tungstenite::Message::Close(_) => return Err("closed".into()),
            _ => {}
        }
    }
}

pub(crate) fn would_block(error: &tungstenite::Error) -> bool {
    matches!(error, tungstenite::Error::Io(e)
        if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

#[cfg(unix)]
pub(crate) fn pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    unsafe {
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let ends = (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]));
        for fd in fds {
            libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) | libc::O_NONBLOCK);
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        Ok(ends)
    }
}

#[cfg(unix)]
pub(crate) fn ring(bell: &OwnedFd) {
    unsafe {
        libc::write(bell.as_raw_fd(), [1u8].as_ptr().cast(), 1);
    }
}

#[cfg(unix)]
pub(crate) fn drain(heard: &OwnedFd) -> bool {
    let mut buf = [0u8; 64];
    loop {
        match unsafe { libc::read(heard.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } {
            0 => return false,
            n if n > 0 => continue,
            _ => return true,
        }
    }
}

#[cfg(unix)]
pub(crate) fn wait(fds: &mut [libc::pollfd]) {
    unsafe {
        libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1);
    }
}

#[cfg(unix)]
pub(crate) fn poll_fd(fd: &impl AsRawFd, events: libc::c_short) -> libc::pollfd {
    libc::pollfd { fd: fd.as_raw_fd(), events, revents: 0 }
}

#[cfg(unix)]
const QUIET_MS: libc::c_int = 2000;
const SERVE_MAX_READS: usize = 32;
const SERVE_READ_BUDGET: Duration = Duration::from_millis(8);
const PUMP_MAX_FRAMES: usize = 32;
const PUMP_TIME_BUDGET: Duration = Duration::from_millis(6);

fn serve(
    mut socket: Socket,
    rx: mpsc::Receiver<String>,
    frames: Frames,
    closing: Arc<AtomicBool>,
    #[cfg(unix)] heard: OwnedFd,
) {
    #[cfg(unix)]
    let _ = socket.get_ref().set_nonblocking(true);
    #[cfg(not(unix))]
    let _ = socket.get_ref().set_read_timeout(Some(Duration::from_millis(15)));
    let fail = |error: tungstenite::Error| frames.push(None, Some(error.to_string()));
    let mut pending_out: VecDeque<tungstenite::Message> = VecDeque::new();
    let mut rx_disconnected = false;
    #[cfg(unix)]
    let mut read_some = false;
    loop {
        if closing.load(Ordering::Acquire) {
            let _ = socket.close(None);
            let _ = socket.flush();
            frames.push(None, Some("closed".into()));
            return;
        }
        let mut write_blocked = false;
        loop {
            let msg = match pending_out.pop_front() {
                Some(msg) => msg,
                None => {
                    if rx_disconnected {
                        let _ = socket.close(None);
                        let _ = socket.flush();
                        return;
                    }
                    match rx.try_recv() {
                        Ok(text) => tungstenite::Message::text(text),
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            let _ = socket.close(None);
                            let _ = socket.flush();
                            return;
                        }
                    }
                }
            };
            // Note on tungstenite's `WebSocket::write` semantics:
            // - `Err(WriteBufferFull(msg))`: `msg` did NOT fit in tungstenite's internal
            //   `out_buffer`, so we MUST push `*msg` back to the front of `pending_out`
            //   whenever flushing cannot accept it yet (never drop it).
            // - `Err(Io(WouldBlock))`: tungstenite already formatted `msg` into its internal
            //   `out_buffer` before the underlying non-blocking TCP write returned WouldBlock,
            //   so `socket.flush()` will drain it without re-queuing (re-queuing would duplicate).
            //   Setting `write_blocked = true` ensures that if `socket.flush()` succeeds right
            //   below we loop immediately to keep draining `rx` instead of sleeping in `poll()`.
            match socket.write(msg) {
                Ok(()) => {}
                Err(error) if would_block(&error) => {
                    write_blocked = true;
                    break;
                }
                Err(tungstenite::Error::WriteBufferFull(msg)) => match socket.flush() {
                    Ok(()) => match socket.write(*msg) {
                        Ok(()) => {}
                        Err(error) if would_block(&error) => {
                            write_blocked = true;
                            break;
                        }
                        Err(tungstenite::Error::WriteBufferFull(msg)) => {
                            pending_out.push_front(*msg);
                            write_blocked = true;
                            break;
                        }
                        Err(error) => return fail(error),
                    },
                    Err(error) if would_block(&error) => {
                        pending_out.push_front(*msg);
                        write_blocked = true;
                        break;
                    }
                    Err(error) => return fail(error),
                },
                Err(error) => return fail(error),
            }
        }
        let flush_blocked = match socket.flush() {
            Ok(()) => false,
            Err(error) if would_block(&error) => true,
            Err(error) => return fail(error),
        };
        if !flush_blocked && (write_blocked || !pending_out.is_empty()) {
            continue;
        }
        let unsent = flush_blocked || !pending_out.is_empty();
        let read_started = std::time::Instant::now();
        let mut reads = 0usize;
        let mut skip_poll = false;
        while reads < SERVE_MAX_READS && read_started.elapsed() < SERVE_READ_BUDGET {
            if closing.load(Ordering::Acquire) {
                skip_poll = true;
                break;
            }
            if !flush_blocked && !rx_disconnected && pending_out.is_empty() {
                match rx.try_recv() {
                    Ok(text) => {
                        pending_out.push_back(tungstenite::Message::text(text));
                        skip_poll = true;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => {
                        rx_disconnected = true;
                        skip_poll = true;
                        break;
                    }
                }
            }
            match socket.read() {
                Ok(tungstenite::Message::Text(text)) => {
                    reads += 1;
                    #[cfg(unix)]
                    {
                        read_some = true;
                    }
                    for line in text.as_str().lines().filter(|l| !l.trim().is_empty()) {
                        if let Ok(frame) = serde_json::from_str(line) {
                            frames.push(Some(frame), None);
                        }
                    }
                }
                Ok(tungstenite::Message::Close(_)) => {
                    frames.push(None, Some("closed".into()));
                    return;
                }
                Ok(_) => {
                    reads += 1;
                }
                Err(error) if would_block(&error) => break,
                Err(error) => return fail(error),
            }
        }
        if reads >= SERVE_MAX_READS || read_started.elapsed() >= SERVE_READ_BUDGET {
            skip_poll = true;
        }
        #[cfg(unix)]
        if !skip_poll {
            let out = if unsent { libc::POLLOUT } else { 0 };
            let mut fds = [poll_fd(socket.get_ref(), libc::POLLIN | out), poll_fd(&heard, libc::POLLIN)];
            let woken = unsafe {
                libc::poll(
                    fds.as_mut_ptr(),
                    fds.len() as libc::nfds_t,
                    if read_some { QUIET_MS } else { -1 },
                )
            };
            if woken == 0 {
                read_some = false;
                zgx_desktop::release_thread_heap();
            }
            if fds[1].revents != 0 {
                drain(&heard);
            }
        }
        #[cfg(not(unix))]
        let _ = (unsent, skip_poll);
    }
}

pub fn connect(port: u16, token: Option<String>) -> impl Future<Output = Result<Rpc, DialError>> {
    let frames = Frames(Arc::default());
    let (tx, rx) = mpsc::channel::<String>();
    let opened = Arc::new(Mutex::new((None::<Result<(), DialError>>, None::<Waker>)));
    #[cfg(unix)]
    let (heard, bell) = match pipe() {
        Ok((heard, bell)) => (Some(heard), Some(Arc::new(bell))),
        Err(error) => {
            opened.lock().unwrap().0 = Some(Err(DialError::Other(error.to_string())));
            (None, None)
        }
    };
    let (thread_frames, thread_opened) = (frames.clone(), opened.clone());
    let closing = Arc::new(AtomicBool::new(false));
    let thread_closing = closing.clone();
    let open = move |result: Result<(), DialError>| {
        let waker = {
            let mut state = thread_opened.lock().unwrap();
            state.0 = Some(result);
            state.1.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    };
    #[cfg(unix)]
    let ready = heard.is_some();
    #[cfg(not(unix))]
    let ready = true;
    let spawned = ready.then(|| {
        std::thread::Builder::new().name("zeron-ipc".into()).spawn(move || {
            let socket = match dial(port, token.as_deref()) {
                Ok(socket) => socket,
                Err(error) => {
                    open(Err(error));
                    return;
                }
            };
            open(Ok(()));
            #[cfg(unix)]
            if let Some(heard) = heard {
                serve(socket, rx, thread_frames, thread_closing, heard);
            }
            #[cfg(not(unix))]
            serve(socket, rx, thread_frames, thread_closing);
        })
    });
    if let Some(Err(error)) = spawned {
        let mut state = opened.lock().unwrap();
        state.0 = Some(Err(DialError::Other(error.to_string())));
    }
    let mut client = Some((tx, frames, closing));
    #[cfg(unix)]
    let mut bell = bell;
    std::future::poll_fn(move |cx| {
        let mut state = opened.lock().unwrap();
        match state.0.take() {
            Some(Ok(())) => {
                let (tx, frames, closing) = client.take().expect("polled after completion");
                Poll::Ready(Ok(Rpc(Rc::new(Inner {
                    tx,
                    #[cfg(unix)]
                    bell: bell.take().expect("a bell, as the thread was started"),
                    frames,
                    closing,
                    next_id: Cell::new(1),
                    pending: RefCell::default(),
                    closed: Cell::new(false),
                }))))
            }
            Some(Err(error)) => Poll::Ready(Err(error)),
            None => {
                state.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    })
}

type Reply = Rc<RefCell<(Option<Result<Value, String>>, Option<Waker>)>>;

enum Pending {
    Call(Reply),
    Watch(Watching),
}

struct Watching {
    on_item: Option<Box<dyn FnMut(Value)>>,
    on_end: Option<Box<dyn FnOnce(String)>>,
}

struct Inner {
    tx: mpsc::Sender<String>,
    #[cfg(unix)]
    bell: Arc<OwnedFd>,
    frames: Frames,
    closing: Arc<AtomicBool>,
    next_id: Cell<u64>,
    pending: RefCell<HashMap<u64, Pending>>,
    closed: Cell<bool>,
}

#[derive(Clone)]
pub struct Rpc(Rc<Inner>);

struct PendingCallGuard(Option<(Rc<Inner>, u64)>);

impl PendingCallGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }

    fn cancel(&mut self) {
        if let Some((inner, id)) = self.0.take() {
            let removed = inner.pending.borrow_mut().remove(&id);
            drop(removed);
        }
    }
}

impl Drop for PendingCallGuard {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Rpc {
    pub fn same(&self, other: &Rpc) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    fn send(&self, method: &str, params: Value) -> u64 {
        let id = self.0.next_id.get();
        self.0.next_id.set(id + 1);
        self.post(json!({ "id": id, "method": method, "params": params }).to_string());
        id
    }

    fn post(&self, text: String) {
        let _ = self.0.tx.send(text);
        #[cfg(unix)]
        ring(&self.0.bell);
    }

    pub fn is_closed(&self) -> bool {
        self.0.closed.get()
    }

    pub fn close(&self) {
        self.0.closed.set(true);
        self.0.closing.store(true, Ordering::Release);
        #[cfg(unix)]
        ring(&self.0.bell);
    }

    #[cfg(test)]
    pub(crate) fn loopback() -> (Rpc, RpcLoopback) {
        #[cfg(unix)]
        let (heard, bell) = pipe().expect("loopback pipe");
        let (tx, rx) = mpsc::channel::<String>();
        let frames = Frames(Arc::default());
        let closing = Arc::new(AtomicBool::new(false));
        let rpc = Rpc(Rc::new(Inner {
            tx,
            #[cfg(unix)]
            bell: Arc::new(bell),
            frames: frames.clone(),
            closing: closing.clone(),
            next_id: Cell::new(1),
            pending: RefCell::default(),
            closed: Cell::new(false),
        }));
        let loopback = RpcLoopback {
            rx,
            frames,
            closing,
            #[cfg(unix)]
            heard,
        };
        (rpc, loopback)
    }

    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.0.pending.borrow().len()
    }

    #[cfg(test)]
    pub(crate) fn pending_call_count(&self) -> usize {
        self.0
            .pending
            .borrow()
            .values()
            .filter(|p| matches!(p, Pending::Call(_)))
            .count()
    }

    #[cfg(test)]
    pub(crate) fn pending_watch_count(&self) -> usize {
        self.0
            .pending
            .borrow()
            .values()
            .filter(|p| matches!(p, Pending::Watch(_)))
            .count()
    }

    pub fn call(&self, method: &str, params: Value) -> Pin<Box<dyn Future<Output = Result<Value, String>>>> {
        let reply: Reply = Rc::default();
        let mut guard = if self.is_closed() {
            reply.borrow_mut().0 = Some(Err("closed".into()));
            PendingCallGuard(None)
        } else {
            let id = self.send(method, params);
            self.0
                .pending
                .borrow_mut()
                .insert(id, Pending::Call(reply.clone()));
            PendingCallGuard(Some((self.0.clone(), id)))
        };
        Box::pin(std::future::poll_fn(move |cx| {
            let mut slot = reply.borrow_mut();
            match slot.0.take() {
                Some(result) => {
                    guard.disarm();
                    Poll::Ready(result)
                }
                None => {
                    slot.1 = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }))
    }

    pub fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>>>> {
        let reply: Reply = Rc::default();
        let mut guard = if self.is_closed() {
            reply.borrow_mut().0 = Some(Err("closed".into()));
            PendingCallGuard(None)
        } else {
            let id = self.send(method, params);
            self.0
                .pending
                .borrow_mut()
                .insert(id, Pending::Call(reply.clone()));
            PendingCallGuard(Some((self.0.clone(), id)))
        };
        let mut sleep: Option<Pin<Box<dyn Future<Output = ()>>>> = None;
        Box::pin(std::future::poll_fn(move |cx| {
            let mut slot = reply.borrow_mut();
            if let Some(result) = slot.0.take() {
                guard.disarm();
                return Poll::Ready(result);
            }
            let timer = sleep.get_or_insert_with(|| Box::pin(zgx::timer::sleep(timeout)));
            if timer.as_mut().poll(cx).is_ready() {
                drop(slot);
                guard.cancel();
                return Poll::Ready(Err("timed out".into()));
            }
            slot.1 = Some(cx.waker().clone());
            Poll::Pending
        }))
    }

    pub fn watch(&self, method: &str, params: Value, on_item: impl FnMut(Value) + 'static) -> Watch {
        self.watch_ending(method, params, on_item, |_| {})
    }

    pub fn watch_ending(
        &self,
        method: &str,
        params: Value,
        on_item: impl FnMut(Value) + 'static,
        on_end: impl FnOnce(String) + 'static,
    ) -> Watch {
        if self.is_closed() {
            on_end("closed".into());
            return Watch { rpc: self.clone(), id: 0 };
        }
        let id = self.send(method, params);
        self.0.pending.borrow_mut().insert(
            id,
            Pending::Watch(Watching {
                on_item: Some(Box::new(on_item)),
                on_end: Some(Box::new(on_end)),
            }),
        );
        Watch { rpc: self.clone(), id }
    }

    fn finish_closed(&self) {
        self.0.closed.set(true);
        let pending: Vec<Pending> = self.0.pending.borrow_mut().drain().map(|(_, p)| p).collect();
        for pending in pending {
            match pending {
                Pending::Call(reply) => {
                    let mut slot = reply.borrow_mut();
                    slot.0 = Some(Err("closed".into()));
                    if let Some(waker) = slot.1.take() {
                        waker.wake();
                    }
                }
                Pending::Watch(Watching { on_end: Some(on_end), .. }) => on_end("closed".into()),
                Pending::Watch(_) => {}
            }
        }
    }

    pub async fn pump(&self) -> String {
        std::future::poll_fn(|cx| {
            let started = std::time::Instant::now();
            let mut routed = 0usize;
            loop {
                match self.0.frames.pop_or_register(cx.waker()) {
                    Pop::Frame(frame) => {
                        self.route(frame);
                        routed += 1;
                        if routed >= PUMP_MAX_FRAMES || started.elapsed() >= PUMP_TIME_BUDGET {
                            if self.0.frames.has_pending_or_register(cx.waker()) {
                                cx.waker().wake_by_ref();
                            }
                            return Poll::Pending;
                        }
                    }
                    Pop::Empty => return Poll::Pending,
                    Pop::Closed(reason) => {
                        self.finish_closed();
                        return Poll::Ready(reason);
                    }
                }
            }
        })
        .await
    }

    fn route(&self, mut frame: Value) {
        let Some(id) = frame.get("id").and_then(Value::as_u64) else {
            return;
        };
        let result = if let Some(error) = frame.get("err") {
            Some(Err(error.as_str().unwrap_or("error").to_owned()))
        } else {
            frame.get_mut("ok").map(|ok| Ok(ok.take()))
        };
        let mut pending = self.0.pending.borrow_mut();
        match pending.get_mut(&id) {
            Some(Pending::Call(_)) => {
                if let (Some(Pending::Call(reply)), Some(result)) = (pending.remove(&id), result) {
                    drop(pending);
                    let mut slot = reply.borrow_mut();
                    slot.0 = Some(result);
                    if let Some(waker) = slot.1.take() {
                        waker.wake();
                    }
                }
            }
            Some(Pending::Watch(watching)) => {
                if frame.get("done").is_some() || frame.get("err").is_some() {
                    let on_end = watching.on_end.take();
                    let removed = pending.remove(&id);
                    drop(pending);
                    drop(removed);
                    if let Some(on_end) = on_end {
                        let why = match frame.get("err") {
                            Some(error) => error.as_str().unwrap_or("error").to_owned(),
                            None => "done".to_owned(),
                        };
                        on_end(why);
                    }
                    return;
                }
                let Some(item) = frame.get_mut("item").map(Value::take) else {
                    return;
                };
                let Some(mut on_item) = watching.on_item.take() else {
                    return;
                };
                drop(pending);
                on_item(item);
                let mut on_item = Some(on_item);
                if let Some(Pending::Watch(watching)) = self.0.pending.borrow_mut().get_mut(&id) {
                    watching.on_item = on_item.take();
                }
                drop(on_item);
            }
            None => {}
        }
    }
}

pub type Again = Box<dyn FnOnce()>;

pub struct SetUpWatch(Rc<RefCell<Option<Watch>>>);

impl Rpc {
    pub fn watch_set_up(
        &self,
        method: &str,
        params: Value,
        on_item: impl FnMut(Value) + 'static,
        wait: impl Fn(Again) + 'static,
    ) -> SetUpWatch {
        let slot: Rc<RefCell<Option<Watch>>> = Rc::default();
        let on_item: Rc<RefCell<dyn FnMut(Value)>> = Rc::new(RefCell::new(on_item));
        let wait: Rc<dyn Fn(Again)> = Rc::new(wait);
        let watch = set_up_watch(self.clone(), method.to_string(), params, on_item, wait, Rc::downgrade(&slot));
        *slot.borrow_mut() = Some(watch);
        SetUpWatch(slot)
    }
}

fn set_up_watch(
    rpc: Rpc,
    method: String,
    params: Value,
    on_item: Rc<RefCell<dyn FnMut(Value)>>,
    wait: Rc<dyn Fn(Again)>,
    slot: std::rc::Weak<RefCell<Option<Watch>>>,
) -> Watch {
    let heard = on_item.clone();
    let (again_rpc, again_method, again_params) = (rpc.clone(), method.clone(), params.clone());
    rpc.watch_ending(
        &method,
        params,
        move |item| (heard.borrow_mut())(item),
        move |why| {
            if !why.contains("setup_incomplete") {
                return;
            }
            let w = wait.clone();
            wait(Box::new(move || {
                let Some(held) = slot.upgrade() else { return };
                if again_rpc.is_closed() {
                    return;
                }
                let watch = set_up_watch(again_rpc, again_method, again_params, on_item, w, Rc::downgrade(&held));
                *held.borrow_mut() = Some(watch);
            }));
        },
    )
}

#[cfg(test)]
pub(crate) struct RpcLoopback {
    rx: mpsc::Receiver<String>,
    frames: Frames,
    closing: Arc<AtomicBool>,
    #[cfg(unix)]
    heard: OwnedFd,
}

#[cfg(test)]
impl RpcLoopback {
    pub(crate) fn drain_outbound(&self) -> Vec<Value> {
        #[cfg(unix)]
        {
            drain(&self.heard);
        }
        let mut out = Vec::new();
        while let Ok(text) = self.rx.try_recv() {
            if let Ok(frame) = serde_json::from_str::<Value>(&text) {
                out.push(frame);
            }
        }
        out
    }

    pub(crate) fn push_frame(&self, frame: Value) {
        self.frames.push(Some(frame), None);
    }

    pub(crate) fn close_server(&self, reason: &str) {
        self.frames.push(None, Some(reason.to_owned()));
    }

    pub(crate) fn client_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }
}

pub struct Watch {
    rpc: Rpc,
    id: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let removed = self.rpc.0.pending.borrow_mut().remove(&self.id);
        let was_pending = removed.is_some();
        drop(removed);
        if was_pending && !self.rpc.is_closed() {
            self.rpc.post(json!({ "id": self.id, "cancel": true }).to_string());
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn engine_answering(answer: Option<Value>) -> (u16, std::path::PathBuf) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("zgx-ask-now-{port}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ipc-token"), "token").unwrap();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let Ok(tungstenite::Message::Text(text)) = socket.read() else { return };
            let request: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(request["method"], "WatchPlugins");
            match answer {
                Some(item) => {
                    let other = json!({ "id": 7, "item": "not this one" }).to_string();
                    socket.send(tungstenite::Message::text(other)).unwrap();
                    let frame = json!({ "id": request["id"], "item": item }).to_string();
                    socket.send(tungstenite::Message::text(frame)).unwrap();
                    let _ = socket.read();
                }
                None => std::thread::sleep(Duration::from_secs(2)),
            }
        });
        (port, dir)
    }

    #[test]
    fn asking_now_takes_the_first_answer_or_none_in_time() {
        let (port, dir) = engine_answering(Some(json!({ "plugins": [{ "id": "git" }] })));
        let list = ask_now(port, &dir, "WatchPlugins", json!({}), Duration::from_secs(2)).unwrap();
        assert_eq!(list["plugins"][0]["id"], "git");

        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let started = std::time::Instant::now();
        assert!(ask_now(free, &dir, "WatchPlugins", json!({}), Duration::from_secs(2)).is_none());
        assert!(started.elapsed() < Duration::from_secs(1), "refused at once");

        let (port, dir) = engine_answering(None);
        let started = std::time::Instant::now();
        assert!(ask_now(port, &dir, "WatchPlugins", json!({}), Duration::from_millis(150)).is_none());
        assert!(started.elapsed() < Duration::from_millis(600), "waited {:?}", started.elapsed());
    }

    fn loopback() -> (Rpc, Frames, OwnedFd) {
        let (heard, bell) = pipe().unwrap();
        let (tx, _rx) = mpsc::channel::<String>();
        let frames = Frames(Arc::default());
        let rpc = Rpc(Rc::new(Inner {
            tx,
            bell: Arc::new(bell),
            frames: frames.clone(),
            closing: Arc::default(),
            next_id: Cell::new(1),
            pending: RefCell::default(),
            closed: Cell::new(false),
        }));
        (rpc, frames, heard)
    }

    #[test]
    fn a_watch_that_ends_says_why_once_and_never_after_its_handle_drops() {
        let (rpc, frames, _heard) = loopback();
        let ended: Rc<RefCell<Vec<String>>> = Rc::default();
        let items: Rc<Cell<u32>> = Rc::default();
        let (e, i) = (ended.clone(), items.clone());
        let watch = rpc.watch_ending("W", json!({}), move |_| i.set(i.get() + 1), move |why| e.borrow_mut().push(why));
        rpc.route(json!({ "id": watch.id, "item": 1 }));
        rpc.route(json!({ "id": watch.id, "item": 2 }));
        assert_eq!(items.get(), 2);
        rpc.route(json!({ "id": watch.id, "err": "no checkout" }));
        assert_eq!(*ended.borrow(), vec!["no checkout".to_string()]);
        rpc.route(json!({ "id": watch.id, "item": 3 }));
        drop(watch);
        assert_eq!((items.get(), ended.borrow().len()), (2, 1));

        let e = ended.clone();
        let quiet = rpc.watch_ending("W", json!({}), |_| {}, move |why| e.borrow_mut().push(why));
        let id = quiet.id;
        drop(quiet);
        rpc.route(json!({ "id": id, "err": "late" }));
        assert_eq!(ended.borrow().len(), 1);

        let e = ended.clone();
        let _open = rpc.watch_ending("W", json!({}), |_| {}, move |why| e.borrow_mut().push(why));
        frames.push(None, Some("gone".into()));
        let mut pump = std::pin::pin!(rpc.pump());
        let waker = std::task::Waker::noop();
        assert!(pump.as_mut().poll(&mut std::task::Context::from_waker(waker)).is_ready());
        assert_eq!(*ended.borrow(), vec!["no checkout".to_string(), "closed".to_string()]);
    }

    #[test]
    fn a_watch_answered_setup_incomplete_is_watched_again_once_set_up() {
        let (rpc, _frames, _heard) = loopback();
        let heard: Rc<RefCell<Vec<Value>>> = Rc::default();
        let waiting: Rc<RefCell<Vec<Again>>> = Rc::default();
        let (h, w) = (heard.clone(), waiting.clone());
        let watch = rpc.watch_set_up("WatchPlugins", json!({}), move |v| h.borrow_mut().push(v), move |again| w.borrow_mut().push(again));
        let first = watch.0.borrow().as_ref().unwrap().id;
        rpc.route(json!({ "id": first, "err": "capability error: setup_incomplete" }));
        assert!(heard.borrow().is_empty());
        assert_eq!(waiting.borrow().len(), 1, "waits for setup");
        let again = waiting.borrow_mut().pop().unwrap();
        again();
        let second = watch.0.borrow().as_ref().unwrap().id;
        assert_ne!(first, second, "a new watch");
        rpc.route(json!({ "id": second, "item": { "plugins": [{ "id": "git", "status": "on" }] } }));
        assert_eq!(heard.borrow().len(), 1);
        assert_eq!(heard.borrow()[0]["plugins"][0]["id"], "git");
        rpc.route(json!({ "id": second, "err": "offline" }));
        assert!(waiting.borrow().is_empty());
        let (h, w) = (heard.clone(), waiting.clone());
        let dropped = rpc.watch_set_up("WatchPlugins", json!({}), move |v| h.borrow_mut().push(v), move |again| w.borrow_mut().push(again));
        let id = dropped.0.borrow().as_ref().unwrap().id;
        rpc.route(json!({ "id": id, "err": "setup_incomplete" }));
        drop(dropped);
        let again = waiting.borrow_mut().pop().unwrap();
        let before = rpc.0.next_id.get();
        again();
        assert_eq!(rpc.0.next_id.get(), before, "nothing asked");
    }

    #[test]
    fn call_with_timeout_unregisters_pending_call_on_expiry_and_drop() {
        let (rpc, _frames, _heard) = loopback();

        // Dropping a pending future before completion cleans up `pending`.
        let dropped = rpc.call_with_timeout("ListPlugins", json!({}), Duration::from_secs(10));
        assert_eq!(rpc.0.pending.borrow().len(), 1);
        drop(dropped);
        assert!(rpc.0.pending.borrow().is_empty(), "dropping call_with_timeout must unregister pending id");

        // Expiring a stalled call returns `Err("timed out")` and unregisters `pending`.
        let mut stalled = rpc.call_with_timeout("ListPlugins", json!({}), Duration::from_millis(5));
        assert_eq!(rpc.0.pending.borrow().len(), 1);
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let outcome = loop {
            if let Poll::Ready(res) = stalled.as_mut().poll(&mut cx) {
                break res;
            }
            assert!(std::time::Instant::now() < deadline, "timeout did not fire");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(outcome, Err("timed out".into()));
        assert!(rpc.0.pending.borrow().is_empty(), "timed-out call must unregister pending id");
    }

    #[test]
    fn explicit_token_file_overrides_default_and_falls_back_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ipc-token"), "primary-token\n").unwrap();
        let org_dir = dir.path().join("orgs/org_b/user_1");
        std::fs::create_dir_all(&org_dir).unwrap();
        let org_token = org_dir.join("ipc-token");
        std::fs::write(&org_token, "secondary-token\n").unwrap();

        assert_eq!(read_token_or_file(dir.path(), None).as_deref(), Some("primary-token"));
        assert_eq!(
            read_token_or_file(dir.path(), Some(&org_token)).as_deref(),
            Some("secondary-token")
        );
        assert_eq!(
            read_token_or_file(dir.path(), Some(&org_dir.join("missing"))).as_deref(),
            Some("primary-token")
        );
    }

    #[test]
    fn pump_yields_after_bounded_frames_and_rewakes_under_continuous_refill() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Wake;

        struct CountWake(AtomicUsize);
        impl Wake for CountWake {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::AcqRel);
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.fetch_add(1, Ordering::AcqRel);
            }
        }

        let (rpc, frames, _heard) = loopback();
        let routed = Rc::new(Cell::new(0usize));
        let pushed = Rc::new(Cell::new(0usize));
        let total_target = PUMP_MAX_FRAMES * 3 + 7;

        let (r_cb, p_cb, f_cb) = (routed.clone(), pushed.clone(), frames.clone());
        let watch_id = Rc::new(Cell::new(0u64));
        let wid_cb = watch_id.clone();
        let _watch = rpc.watch("Stream", json!({}), move |_| {
            r_cb.set(r_cb.get() + 1);
            // Continuously refill inbox during routing to simulate a mid-stream frame flood.
            if p_cb.get() < total_target {
                let n = p_cb.get();
                p_cb.set(n + 1);
                f_cb.push(Some(json!({ "id": wid_cb.get(), "item": n })), None);
            }
        });
        watch_id.set(_watch.id);

        for n in 0..10 {
            pushed.set(pushed.get() + 1);
            frames.push(Some(json!({ "id": _watch.id, "item": n })), None);
        }

        let wake_counter = Arc::new(CountWake(AtomicUsize::new(0)));
        let waker = Waker::from(wake_counter.clone());
        let mut cx = std::task::Context::from_waker(&waker);
        let mut pump = std::pin::pin!(rpc.pump());

        // First poll must yield after PUMP_MAX_FRAMES and re-wake itself for the next tick.
        assert!(pump.as_mut().poll(&mut cx).is_pending());
        assert_eq!(routed.get(), PUMP_MAX_FRAMES, "must yield after bounded frame count");
        assert!(
            wake_counter.0.load(Ordering::Acquire) >= 1,
            "must re-wake task when frames remain after yielding"
        );

        // Subsequent polls drain the remaining frames in bounded batches without stalling.
        let mut ticks = 1usize;
        while routed.get() < total_target {
            wake_counter.0.store(0, Ordering::Release);
            let before = routed.get();
            assert!(pump.as_mut().poll(&mut cx).is_pending());
            let delta = routed.get() - before;
            assert!(delta > 0 && delta <= PUMP_MAX_FRAMES, "bounded batch: {delta}");
            if routed.get() < total_target {
                assert!(wake_counter.0.load(Ordering::Acquire) >= 1);
            }
            ticks += 1;
            assert!(ticks <= 16, "too many ticks to drain");
        }
        assert_eq!(routed.get(), total_target);

        // Once completely drained, polling does not spuriously self-wake.
        wake_counter.0.store(0, Ordering::Release);
        assert!(pump.as_mut().poll(&mut cx).is_pending());
        assert_eq!(wake_counter.0.load(Ordering::Acquire), 0);

        // Also verify yielding works cleanly under zgx::task::LocalExecutor::tick().
        let mut exec = zgx::task::LocalExecutor::new();
        let (rpc2, frames2, _heard2) = loopback();
        let seen2 = Rc::new(Cell::new(0usize));
        let s2 = seen2.clone();
        let _w2 = rpc2.watch("Stream2", json!({}), move |_| s2.set(s2.get() + 1));
        for n in 0..(PUMP_MAX_FRAMES + 10) {
            frames2.push(Some(json!({ "id": _w2.id, "item": n })), None);
        }
        let rpc2_pump = rpc2.clone();
        exec.spawn(async move {
            let _ = rpc2_pump.pump().await;
        });
        exec.tick();
        assert_eq!(seen2.get(), PUMP_MAX_FRAMES);
        assert!(exec.has_ready(), "LocalExecutor must still have pump queued for next tick");
        exec.tick();
        assert_eq!(seen2.get(), PUMP_MAX_FRAMES + 10);
    }

    #[test]
    fn serve_drains_outbound_cancel_promptly_under_continuous_inbound_flood() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cancel_seen = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::new(AtomicBool::new(false));
        let (server_cancel, server_stop) = (cancel_seen.clone(), stop_server.clone());

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            let _ = socket.get_ref().set_nonblocking(true);
            let mut seq = 0u64;
            while !server_stop.load(Ordering::Acquire) {
                for _ in 0..8 {
                    let frame = json!({ "id": 1, "item": { "seq": seq } }).to_string();
                    seq += 1;
                    match socket.write(tungstenite::Message::text(frame)) {
                        Ok(()) => {}
                        Err(e) if would_block(&e) => break,
                        Err(tungstenite::Error::WriteBufferFull(_)) => break,
                        Err(_) => return,
                    }
                }
                let _ = socket.flush();
                loop {
                    match socket.read() {
                        Ok(tungstenite::Message::Text(text)) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&text)
                                && v["id"] == 1
                                && v["cancel"] == true
                            {
                                server_cancel.store(true, Ordering::Release);
                                return;
                            }
                        }
                        Ok(tungstenite::Message::Close(_)) => return,
                        Ok(_) => {}
                        Err(e) if would_block(&e) => break,
                        Err(_) => return,
                    }
                }
                std::thread::yield_now();
            }
        });

        let socket = dial(port, None).unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let frames = Frames(Arc::default());
        let closing = Arc::new(AtomicBool::new(false));
        let (heard, bell) = pipe().unwrap();
        let (t_frames, t_closing) = (frames.clone(), closing.clone());
        let client = std::thread::spawn(move || {
            serve(socket, rx, t_frames, t_closing, heard);
        });

        // Wait until inbound flood is actively arriving.
        let wait_start = std::time::Instant::now();
        while frames.0.lock().unwrap().frames.len() < 20 {
            assert!(wait_start.elapsed() < Duration::from_secs(2), "flood did not arrive");
            std::thread::sleep(Duration::from_millis(2));
        }

        // Send a cancel frame while the server is continuously flooding inbound frames.
        tx.send(json!({ "id": 1, "cancel": true }).to_string()).unwrap();
        ring(&bell);

        let cancel_start = std::time::Instant::now();
        while !cancel_seen.load(Ordering::Acquire) {
            assert!(
                cancel_start.elapsed() < Duration::from_secs(2),
                "serve() starved outbound cancel under continuous inbound flood"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        closing.store(true, Ordering::Release);
        ring(&bell);
        stop_server.store(true, Ordering::Release);
        client.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn serve_survives_write_buffer_full_without_disconnecting() {
        use tungstenite::client::IntoClientRequest;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::<u64>::new()));
        let server_received = received.clone();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            loop {
                match socket.read() {
                    Ok(tungstenite::Message::Text(text)) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&text)
                            && let Some(seq) = v["seq"].as_u64()
                        {
                            server_received.lock().unwrap().push(seq);
                        }
                    }
                    Ok(tungstenite::Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        // Configure a tiny write_buffer_size + max_write_buffer_size so writing
        // multiple ~90-byte frames back-to-back deterministically triggers WriteBufferFull.
        let stream = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port))).unwrap();
        let _ = stream.set_nodelay(true);
        let req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
        let config = tungstenite::protocol::WebSocketConfig::default()
            .write_buffer_size(128)
            .max_write_buffer_size(160);
        let (socket, _) = tungstenite::client::client_with_config(req, stream, Some(config)).unwrap();

        let (tx, rx) = mpsc::channel::<String>();
        let frames = Frames(Arc::default());
        let closing = Arc::new(AtomicBool::new(false));
        let (heard, bell) = pipe().unwrap();

        let payload_pad = "x".repeat(64);
        let count = 20u64;
        for seq in 0..count {
            tx.send(json!({ "seq": seq, "pad": payload_pad }).to_string()).unwrap();
        }
        ring(&bell);

        let (t_frames, t_closing) = (frames.clone(), closing.clone());
        let client = std::thread::spawn(move || {
            serve(socket, rx, t_frames, t_closing, heard);
        });

        let start = std::time::Instant::now();
        while received.lock().unwrap().len() < count as usize {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "expected {count} messages, got {:?}",
                *received.lock().unwrap()
            );
            assert!(
                frames.0.lock().unwrap().closed.is_none(),
                "connection tore down on WriteBufferFull: {:?}",
                frames.0.lock().unwrap().closed
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let got = received.lock().unwrap().clone();
        assert_eq!(got, (0..count).collect::<Vec<_>>());
        assert!(frames.0.lock().unwrap().closed.is_none());

        closing.store(true, Ordering::Release);
        ring(&bell);
        client.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn watch_drop_does_not_panic_when_dropping_closure_drops_another_watch() {
        let (heard, bell) = pipe().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let frames = Frames(Arc::default());
        let rpc = Rpc(Rc::new(Inner {
            tx,
            bell: Arc::new(bell),
            frames,
            closing: Arc::default(),
            next_id: Cell::new(1),
            pending: RefCell::default(),
            closed: Cell::new(false),
        }));
        let _heard = heard;

        // Dropping outer drops its on_item closure, which owns inner -> nested Watch::drop.
        let inner = rpc.watch("Inner", json!({}), |_| {});
        let inner_id = inner.id;
        let outer = rpc.watch("Outer", json!({}), move |_| {
            let _keep = &inner;
        });
        let outer_id = outer.id;
        assert_eq!(rpc.0.pending.borrow().len(), 2);

        drop(outer);
        assert!(rpc.0.pending.borrow().is_empty(), "both watches removed without BorrowMutError");

        // Verify cancel frames were sent for both inner and outer.
        let mut cancelled = Vec::new();
        while let Ok(text) = rx.try_recv() {
            let frame: Value = serde_json::from_str(&text).unwrap();
            if frame["cancel"] == true {
                cancelled.push(frame["id"].as_u64().unwrap());
            }
        }
        assert!(cancelled.contains(&inner_id) && cancelled.contains(&outer_id), "cancelled={cancelled:?}");

        // Also test Rpc::route handling done/err when on_item captures another Watch.
        let inner2 = rpc.watch("Inner2", json!({}), |_| {});
        let outer2 = rpc.watch("Outer2", json!({}), move |_| {
            let _keep = &inner2;
        });
        let outer2_id = outer2.id;
        rpc.route(json!({ "id": outer2_id, "done": true }));
        assert!(rpc.0.pending.borrow().is_empty(), "route(done) must release pending borrow before dropping on_item");
        drop(outer2);
    }

    #[test]
    fn call_drop_guard_unregisters_pending_entry_on_drop_and_resolves_normally() {
        let (rpc, _frames, _heard) = loopback();

        // Dropping an unfinished Rpc::call() future removes its pending entry.
        let dropped = rpc.call("ListPlugins", json!({}));
        assert_eq!(rpc.0.pending.borrow().len(), 1);
        drop(dropped);
        assert!(rpc.0.pending.borrow().is_empty(), "dropping Rpc::call must unregister pending id");

        // A call that completes normally resolves and leaves pending empty.
        let mut live = rpc.call("EngineInfo", json!({}));
        assert_eq!(rpc.0.pending.borrow().len(), 1);
        let id = *rpc.0.pending.borrow().keys().next().unwrap();
        rpc.route(json!({ "id": id, "ok": { "workspaceScope": "local" } }));
        assert!(rpc.0.pending.borrow().is_empty());
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        assert_eq!(
            live.as_mut().poll(&mut cx),
            Poll::Ready(Ok(json!({ "workspaceScope": "local" })))
        );
    }

    #[test]
    fn watch_ending_on_closed_rpc_fires_on_end_immediately_without_leaking_pending() {
        let (heard, bell) = pipe().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let frames = Frames(Arc::default());
        let rpc = Rpc(Rc::new(Inner {
            tx,
            bell: Arc::new(bell),
            frames: frames.clone(),
            closing: Arc::default(),
            next_id: Cell::new(1),
            pending: RefCell::default(),
            closed: Cell::new(false),
        }));
        let _heard = heard;

        // 1. Explicitly closed via rpc.close().
        rpc.close();
        let ended: Rc<RefCell<Vec<String>>> = Rc::default();
        let e = ended.clone();
        let w = rpc.watch_ending("WatchChats", json!({}), |_| {}, move |why| e.borrow_mut().push(why));
        assert_eq!(*ended.borrow(), vec!["closed".to_string()]);
        assert!(rpc.0.pending.borrow().is_empty(), "closed watch must not insert into pending");
        assert!(rx.try_recv().is_err(), "closed watch must not post outbound request");
        drop(w);
        assert!(rx.try_recv().is_err(), "dropping closed watch must not post cancel");

        // 2. Closed via pump() draining Pop::Closed.
        let (rpc2, frames2, _heard2) = loopback();
        frames2.push(None, Some("gone".into()));
        let mut pump = std::pin::pin!(rpc2.pump());
        let waker = std::task::Waker::noop();
        assert!(pump.as_mut().poll(&mut std::task::Context::from_waker(waker)).is_ready());
        assert!(rpc2.is_closed());
        let ended2: Rc<RefCell<Vec<String>>> = Rc::default();
        let e2 = ended2.clone();
        let _w2 = rpc2.watch_ending("WatchQueue", json!({}), |_| {}, move |why| e2.borrow_mut().push(why));
        assert_eq!(*ended2.borrow(), vec!["closed".to_string()]);
        assert!(rpc2.0.pending.borrow().is_empty());
    }

    #[test]
    fn serve_delivers_all_outbound_frames_and_cancel_under_tcp_would_block_without_loss_or_duplication() {
        use tungstenite::client::IntoClientRequest;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let allow_read = Arc::new(AtomicBool::new(false));
        let received = Arc::new(Mutex::new(Vec::<Value>::new()));
        let (s_allow, s_recv) = (allow_read.clone(), received.clone());

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = tungstenite::accept(stream).unwrap();
            // Pause reading until the client has filled the loopback TCP send buffer and hit WouldBlock.
            while !s_allow.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            loop {
                match socket.read() {
                    Ok(tungstenite::Message::Text(text)) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&text) {
                            let is_cancel = v["cancel"] == true;
                            s_recv.lock().unwrap().push(v);
                            if is_cancel {
                                break;
                            }
                        }
                    }
                    Ok(tungstenite::Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        let stream = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port))).unwrap();
        let _ = stream.set_nodelay(true);
        let req = format!("ws://127.0.0.1:{port}").into_client_request().unwrap();
        // Keep write_buffer_size small so tungstenite flushes immediately into the nonblocking
        // TcpStream, triggering real kernel WouldBlock + WriteBufferFull backpressure.
        let config = tungstenite::protocol::WebSocketConfig::default()
            .write_buffer_size(4096)
            .max_write_buffer_size(16384);
        let (socket, _) = tungstenite::client::client_with_config(req, stream, Some(config)).unwrap();

        let (tx, rx) = mpsc::channel::<String>();
        let frames = Frames(Arc::default());
        let closing = Arc::new(AtomicBool::new(false));
        let (heard, bell) = pipe().unwrap();

        let (t_frames, t_closing) = (frames.clone(), closing.clone());
        let client = std::thread::spawn(move || {
            serve(socket, rx, t_frames, t_closing, heard);
        });

        // Enqueue ~3.2 MiB of outbound RPCs plus a trailing cancel while the server isn't reading,
        // overflowing loopback TCP buffers so `serve()` hits real `WouldBlock` and `WriteBufferFull`.
        let pad = "p".repeat(12 * 1024);
        let count = 250u64;
        for seq in 0..count {
            tx.send(json!({ "id": seq + 1, "seq": seq, "pad": pad }).to_string()).unwrap();
        }
        tx.send(json!({ "id": count + 1, "cancel": true }).to_string()).unwrap();
        ring(&bell);

        // Let serve() block on TCP backpressure briefly before unpausing the server reader.
        std::thread::sleep(Duration::from_millis(50));
        allow_read.store(true, Ordering::Release);

        let start = std::time::Instant::now();
        while received.lock().unwrap().len() < (count as usize + 1) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for outbound frames under WouldBlock: got {} of {}",
                received.lock().unwrap().len(),
                count + 1
            );
            assert!(
                frames.0.lock().unwrap().closed.is_none(),
                "connection closed unexpectedly: {:?}",
                frames.0.lock().unwrap().closed
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let got = received.lock().unwrap().clone();
        assert_eq!(got.len(), count as usize + 1, "exact count with no loss and no duplication");
        let seqs: Vec<u64> = got[..count as usize]
            .iter()
            .map(|v| v["seq"].as_u64().expect("seq field"))
            .collect();
        assert_eq!(seqs, (0..count).collect::<Vec<_>>(), "frames must arrive strictly in order with no drops or duplicates");
        assert_eq!(got[count as usize]["cancel"], true, "trailing cancel frame must arrive intact");

        closing.store(true, Ordering::Release);
        ring(&bell);
        client.join().unwrap();
        server.join().unwrap();
    }
}
