use crate::{
    catalog::Catalog,
    discovery,
    login::{self, CallbackForwarder, CallbackRoutes, CallbackTunnels},
    mux::{self, BoxIo, Connector},
    peer::Peers,
    proxy, signaling,
};
use futures::{StreamExt, stream};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct ProbeMemory {
    verdicts: HashMap<(u32, u64, SocketAddr), Verdict>,
    first_seen: HashMap<(u32, u64, SocketAddr), Instant>,
}
const PROBE_SETTLE: Duration = Duration::from_secs(3);
enum Verdict {
    Http,
    NotHttp {
        retry_at: Instant,
        backoff: Duration,
    },
}
const NOT_HTTP_INITIAL_BACKOFF: Duration = Duration::from_secs(4);
const SCAN_CADENCE: Duration = Duration::from_secs(2);
const SCAN_RESTING_MAX: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Activity {
    live: bool,
    owned: Option<u64>,
}

impl Activity {
    fn active(&self) -> bool {
        self.live || self.owned.is_some()
    }
}

#[derive(Default)]
struct ScanPace {
    resting: u32,
    last: Option<Activity>,
}

impl ScanPace {
    fn next(&mut self, activity: Activity) -> Duration {
        let unchanged = self.last.replace(activity) == Some(activity);
        if activity.live || !unchanged {
            self.resting = 0;
            return SCAN_CADENCE;
        }
        self.resting = self.resting.saturating_add(1).min(8);
        (SCAN_CADENCE * 2u32.pow(self.resting)).min(SCAN_RESTING_MAX)
    }

    fn reset(&mut self) {
        self.resting = 0;
        self.last = None;
    }
}
const NOT_HTTP_MAX_BACKOFF: Duration = Duration::from_secs(60);
const SETTLED_RESCAN_MIN: Duration = Duration::from_millis(100);

pub(crate) struct Planned<T> {
    pub known: Vec<(T, discovery::Listener)>,
    pub probe: Vec<(T, discovery::Listener)>,
    pub settling_until: Option<Instant>,
}

fn probe_key(listener: &discovery::Listener) -> (u32, u64, SocketAddr) {
    (listener.pid, listener.started_at, listener.address)
}

impl ProbeMemory {
    pub(crate) fn plan<T>(
        &mut self,
        candidates: Vec<(T, discovery::Listener)>,
        now: Instant,
    ) -> Planned<T> {
        let present: std::collections::HashSet<_> =
            candidates.iter().map(|(_, l)| probe_key(l)).collect();
        self.verdicts.retain(|key, _| present.contains(key));
        self.first_seen.retain(|key, _| present.contains(key));
        let mut planned = Planned {
            known: Vec::new(),
            probe: Vec::new(),
            settling_until: None,
        };
        for candidate in candidates {
            let key = probe_key(&candidate.1);
            let eligible = *self.first_seen.entry(key).or_insert(now) + PROBE_SETTLE;
            match self.verdicts.get(&key) {
                Some(Verdict::Http) => planned.known.push(candidate),
                Some(Verdict::NotHttp { retry_at, .. }) if *retry_at > now => {}
                _ if eligible > now => {
                    planned.settling_until = Some(
                        planned
                            .settling_until
                            .map_or(eligible, |until| until.min(eligible)),
                    );
                }
                _ => planned.probe.push(candidate),
            }
        }
        planned
    }
    pub(crate) fn record(&mut self, listener: &discovery::Listener, http: bool, now: Instant) {
        let key = probe_key(listener);
        let verdict = if http {
            Verdict::Http
        } else {
            let backoff = match self.verdicts.get(&key) {
                Some(Verdict::NotHttp { backoff, .. }) => (*backoff * 2).min(NOT_HTTP_MAX_BACKOFF),
                _ => NOT_HTTP_INITIAL_BACKOFF,
            };
            Verdict::NotHttp {
                retry_at: now + backoff,
                backoff,
            }
        };
        self.verdicts.insert(key, verdict);
    }
}
#[derive(Clone)]
pub struct PreviewService(Arc<Inner>);
struct TaskRegistry {
    started: bool,
    closed: bool,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

#[derive(Debug, Default, Clone)]
struct PeerRooms {
    /// Authenticated in the Org signaling room (owner's own device or org cloud device).
    org: bool,
    /// Set while the Org room is tearing down a prior non-org peer before promoting to Org.
    /// Rejects interleaving SharedChat sightings so no SharedChat peer can be promoted to `org=true`.
    promoting_org: bool,
    /// Shared chats in which this peer is currently present (used for outgoing signal routing).
    shared_chats: HashSet<String>,
    /// Shared chats we are actively publishing to this peer (used for inbound route authorization).
    published_chats: HashSet<String>,
    /// Most recently sighted room: `None` = Org, `Some(chat_id)` = SharedChat.
    last_room: Option<Option<String>>,
}

impl PeerRooms {
    fn is_empty(&self) -> bool {
        !self.org
            && !self.promoting_org
            && self.shared_chats.is_empty()
            && self.published_chats.is_empty()
    }
}

#[derive(Default)]
struct SignalingRouter {
    org_out: Option<tokio::sync::mpsc::Sender<crate::peer::OutgoingSignal>>,
    chat_outs: HashMap<String, tokio::sync::mpsc::Sender<crate::peer::OutgoingSignal>>,
    peers: HashMap<String, PeerRooms>,
}

impl SignalingRouter {
    fn is_org_peer(&self, device: &str) -> bool {
        self.peers.get(device).is_some_and(|p| p.org)
    }

    fn can_access_shared_chat(&self, device: &str, chat_id: &str) -> bool {
        self.peers
            .get(device)
            .is_some_and(|p| p.published_chats.contains(chat_id))
    }

    fn sight_peer(
        &mut self,
        device: &str,
        room: &signaling::RoomTarget,
        is_signal: bool,
    ) -> signaling::SightingAction {
        match room {
            signaling::RoomTarget::Org => {
                let entry = self.peers.entry(device.to_owned()).or_default();
                if !entry.org
                    && (entry.promoting_org
                        || !entry.shared_chats.is_empty()
                        || !entry.published_chats.is_empty())
                {
                    entry.shared_chats.clear();
                    entry.published_chats.clear();
                    entry.last_room = None;
                    entry.promoting_org = true;
                    signaling::SightingAction::ResetThenAllow
                } else {
                    entry.org = true;
                    entry.promoting_org = false;
                    entry.last_room = Some(None);
                    signaling::SightingAction::Allow
                }
            }
            signaling::RoomTarget::SharedChat { chat_id, publisher } => {
                if !self.chat_outs.contains_key(chat_id) {
                    return signaling::SightingAction::Reject;
                }
                let entry = self.peers.entry(device.to_owned()).or_default();
                if entry.promoting_org {
                    return signaling::SightingAction::Reject;
                }
                if entry.org && is_signal {
                    return signaling::SightingAction::Reject;
                }
                entry.shared_chats.insert(chat_id.clone());
                if *publisher {
                    entry.published_chats.insert(chat_id.clone());
                }
                if !entry.org {
                    entry.last_room = Some(Some(chat_id.clone()));
                }
                signaling::SightingAction::Allow
            }
        }
    }

    fn promote_org(&mut self, device: &str) -> bool {
        let Some(entry) = self.peers.get_mut(device) else {
            return false;
        };
        if !entry.promoting_org {
            return false;
        }
        entry.promoting_org = false;
        entry.org = true;
        entry.shared_chats.clear();
        entry.published_chats.clear();
        entry.last_room = Some(None);
        true
    }

    fn allows_signal(&self, device: &str, room: &signaling::RoomTarget) -> bool {
        let Some(entry) = self.peers.get(device) else {
            return false;
        };
        if entry.promoting_org {
            return false;
        }
        match room {
            signaling::RoomTarget::Org => entry.org,
            signaling::RoomTarget::SharedChat { chat_id, .. } => {
                !entry.org
                    && self.chat_outs.contains_key(chat_id)
                    && entry.shared_chats.contains(chat_id)
            }
        }
    }

    fn remove_peer_from_room(&mut self, device: &str, room: &signaling::RoomTarget) -> bool {
        let signaling::RoomTarget::SharedChat { chat_id, .. } = room else {
            return false;
        };
        let mut revoked = false;
        if let Some(entry) = self.peers.get_mut(device) {
            entry.shared_chats.remove(chat_id);
            entry.published_chats.remove(chat_id);
            if entry.last_room.as_ref().and_then(|r| r.as_deref()) == Some(chat_id.as_str()) {
                entry.last_room = if entry.org {
                    Some(None)
                } else {
                    entry.shared_chats.iter().next().cloned().map(Some)
                };
            }
            if entry.is_empty() {
                self.peers.remove(device);
                revoked = true;
            }
        }
        revoked
    }

    fn revoke_room(&mut self, room: &signaling::RoomTarget) -> Vec<String> {
        let mut revoked = Vec::new();
        match room {
            signaling::RoomTarget::Org => {
                self.peers.retain(|device, entry| {
                    if entry.org || entry.promoting_org {
                        entry.org = false;
                        entry.promoting_org = false;
                        // Always tear down active connections on org revocation — even for
                        // dual-room peers — so active org-privileged streams close immediately.
                        revoked.push(device.clone());
                        if matches!(entry.last_room, Some(None)) {
                            entry.last_room = entry.shared_chats.iter().next().cloned().map(Some);
                        }
                        return !entry.is_empty();
                    }
                    true
                });
            }
            signaling::RoomTarget::SharedChat { chat_id, .. } => {
                self.peers.retain(|device, entry| {
                    let removed_shared = entry.shared_chats.remove(chat_id);
                    let removed_published = entry.published_chats.remove(chat_id);
                    if removed_shared || removed_published {
                        if entry.last_room.as_ref().and_then(|r| r.as_deref())
                            == Some(chat_id.as_str())
                        {
                            entry.last_room = if entry.org {
                                Some(None)
                            } else {
                                entry.shared_chats.iter().next().cloned().map(Some)
                            };
                        }
                        if entry.is_empty() {
                            revoked.push(device.clone());
                            return false;
                        }
                    }
                    true
                });
            }
        }
        revoked
    }

    fn route_outgoing(
        &self,
        to: &str,
    ) -> Option<tokio::sync::mpsc::Sender<crate::peer::OutgoingSignal>> {
        if let Some(peer) = self.peers.get(to) {
            if peer.promoting_org {
                return None;
            }
            if peer.org {
                if let Some(tx) = &self.org_out {
                    return Some(tx.clone());
                }
            }
            if let Some(Some(chat_id)) = &peer.last_room {
                if peer.shared_chats.contains(chat_id) {
                    if let Some(tx) = self.chat_outs.get(chat_id) {
                        return Some(tx.clone());
                    }
                }
            }
            for chat_id in &peer.shared_chats {
                if let Some(tx) = self.chat_outs.get(chat_id) {
                    return Some(tx.clone());
                }
            }
            return None;
        }
        self.org_out.clone()
    }
}

struct RoomTracker {
    router: Arc<Mutex<SignalingRouter>>,
    stop: CancellationToken,
}

impl signaling::RoomPeers for RoomTracker {
    fn on_catalog(&self, device: &str, room: &signaling::RoomTarget) -> signaling::SightingAction {
        if self.stop.is_cancelled() {
            return signaling::SightingAction::Reject;
        }
        lock(&self.router).sight_peer(device, room, false)
    }

    fn on_signal(&self, device: &str, room: &signaling::RoomTarget) -> signaling::SightingAction {
        if self.stop.is_cancelled() {
            return signaling::SightingAction::Reject;
        }
        lock(&self.router).sight_peer(device, room, true)
    }

    fn promote_org(&self, device: &str) -> bool {
        if self.stop.is_cancelled() {
            return false;
        }
        lock(&self.router).promote_org(device)
    }

    fn allows_signal(&self, device: &str, room: &signaling::RoomTarget) -> bool {
        if self.stop.is_cancelled() {
            return false;
        }
        lock(&self.router).allows_signal(device, room)
    }

    fn on_gone(&self, device: &str, room: &signaling::RoomTarget) -> bool {
        if self.stop.is_cancelled() {
            return false;
        }
        lock(&self.router).remove_peer_from_room(device, room)
    }

    fn on_room_closed(&self, room: &signaling::RoomTarget) -> Vec<String> {
        if self.stop.is_cancelled() {
            return Vec::new();
        }
        lock(&self.router).revoke_room(room)
    }
}

struct SharedChatTask {
    publisher: bool,
    stop: CancellationToken,
    handle: Option<tokio::task::JoinHandle<()>>,
}

struct Inner {
    catalog: Catalog,
    stop: CancellationToken,
    tasks: Mutex<TaskRegistry>,
    callback_routes: CallbackRoutes,
    callback_tunnels: CallbackTunnels,
    signaling_wake: Arc<tokio::sync::Notify>,
    peers: std::sync::OnceLock<Peers>,
    signaling_config: Mutex<Option<signaling::Config>>,
    router: Arc<Mutex<SignalingRouter>>,
    shared_chats: Mutex<HashMap<String, SharedChatTask>>,
    streams: StreamServices,
    scan_wake: Arc<tokio::sync::Notify>,
}
type StreamServices = Arc<Mutex<Vec<(String, Arc<dyn Connector>)>>>;

#[derive(Clone, Default)]
pub struct Scope {
    pub chats: Vec<(String, PathBuf)>,
    pub terminals: HashMap<String, String>,
    pub reserved_ports: HashSet<u16>,
    pub live: bool,
}
pub type Projects = Arc<dyn Fn() -> Scope + Send + Sync>;

fn candidates(
    scope: Scope,
    origins: &mut discovery::Origins,
) -> Option<(Vec<(PathBuf, discovery::Listener)>, Activity)> {
    let Scope {
        chats,
        terminals,
        reserved_ports,
        live,
    } = scope;
    let mut canonical = HashMap::new();
    let chats: HashMap<String, PathBuf> = chats
        .into_iter()
        .filter_map(|(chat, cwd)| {
            let cwd = canonical
                .entry(cwd.clone())
                .or_insert_with(|| cwd.canonicalize().ok())
                .clone()?;
            Some((chat, cwd))
        })
        .collect();
    let mut roots: Vec<PathBuf> = chats
        .values()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if roots.is_empty() {
        origins.clear_unreadable();
        return Some((Vec::new(), Activity { live, owned: None }));
    }
    roots.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    let accept = |origin: &str| match origin.split_once(':') {
        Some(("chat", chat)) => chats.contains_key(chat),
        Some(("terminal", terminal)) => terminals.get(terminal).is_some_and(|chat| chats.contains_key(chat)),
        _ => false,
    };
    let owned = discovery::owned_for_roots(origins, &accept, &roots)?;
    let listeners = discovery::owned_listeners(origins, &owned)?;
    let active = Activity {
        live,
        owned: (!owned.is_empty()).then(|| {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            owned.signature().hash(&mut hasher);
            let mut ports: Vec<(u32, SocketAddr)> =
                listeners.iter().map(|l| (l.pid, l.address)).collect();
            ports.sort_unstable();
            ports.hash(&mut hasher);
            hasher.finish()
        }),
    };
    Some((
        listeners
            .into_iter()
            .filter(|l| {
                l.zeron_owned
                    && l.address.port() != cielon_proto::PREVIEW_PROXY_PORT
                    && !reserved_ports.contains(&l.address.port())
                    && l.pid != std::process::id()
                    && !l.is_authentication_command()
                    && !l.is_test_run()
                    && !l.signing_in
            })
            .filter_map(|mut listener| {
                let chat = match listener.origin.as_deref()? {
                    discovery::SIP_ENGINE_SHELL_ORIGIN => {
                        let matched_root = roots.iter().find(|root| listener.belongs_to(root))?;
                        let mut matching: Vec<&str> = chats
                            .iter()
                            .filter(|(_, root)| *root == matched_root)
                            .map(|(chat, _)| chat.as_str())
                            .collect();
                        matching.sort_unstable();
                        (*matching.first()?).to_owned()
                    }
                    origin => match origin.split_once(':')? {
                        ("chat", chat) => chat.to_owned(),
                        ("terminal", terminal) => terminals.get(terminal)?.clone(),
                        _ => return None,
                    },
                };
                let chat_root = chats.get(&chat)?;
                listener.chat_id = Some(chat);
                let root = roots
                    .iter()
                    .find(|root| listener.belongs_to(root))
                    .unwrap_or(chat_root)
                    .clone();
                Some((root, listener))
            })
            .collect(),
        active,
    ))
}
impl PreviewService {
    pub fn new(file: PathBuf, device_id: String, device_name: String) -> anyhow::Result<Self> {
        let signaling_wake = Arc::new(tokio::sync::Notify::new());
        Ok(Self(Arc::new(Inner {
            scan_wake: Arc::new(tokio::sync::Notify::new()),
            catalog: Catalog::open(file, device_id, device_name)?,
            stop: CancellationToken::new(),
            tasks: Mutex::new(TaskRegistry {
                started: false,
                closed: false,
                handles: Vec::new(),
            }),
            callback_routes: CallbackRoutes::notifying(signaling_wake.clone()),
            callback_tunnels: CallbackTunnels::default(),
            signaling_wake,
            peers: std::sync::OnceLock::new(),
            signaling_config: Mutex::new(None),
            router: Arc::new(Mutex::new(SignalingRouter::default())),
            shared_chats: Mutex::new(HashMap::new()),
            streams: StreamServices::default(),
        })))
    }
    fn room_tracker(&self, stop: CancellationToken) -> Arc<dyn signaling::RoomPeers> {
        Arc::new(RoomTracker {
            router: self.0.router.clone(),
            stop,
        })
    }
    pub fn is_org_peer(&self, device: &str) -> bool {
        self.0.router.lock().unwrap().is_org_peer(device)
    }
    pub fn sync_shared_chats(&self, chats: Vec<(String, bool)>) {
        let desired: HashMap<String, bool> = chats.into_iter().collect();
        let config = lock(&self.0.signaling_config).clone();
        let peers = self.0.peers.get().cloned();
        let (started, closed) = {
            let tasks = lock(&self.0.tasks);
            let closed = tasks.closed || self.0.stop.is_cancelled();
            (tasks.started && !closed, closed)
        };
        let desired = if closed { HashMap::new() } else { desired };

        let mut removed_handles = Vec::new();
        let mut revoked_peers = Vec::new();
        {
            let mut active = self.0.shared_chats.lock().unwrap();
            let stale_ids: Vec<String> = active
                .iter()
                .filter_map(|(chat_id, entry)| {
                    (desired.get(chat_id) != Some(&entry.publisher)).then(|| chat_id.clone())
                })
                .collect();
            for chat_id in stale_ids {
                if let Some(mut entry) = active.remove(&chat_id) {
                    entry.stop.cancel();
                    if let Some(handle) = entry.handle.take() {
                        removed_handles.push(handle);
                    }
                }
                {
                    let mut router = self.0.router.lock().unwrap();
                    router.chat_outs.remove(&chat_id);
                    revoked_peers.extend(router.revoke_room(&signaling::RoomTarget::SharedChat {
                        chat_id: chat_id.clone(),
                        publisher: false,
                    }));
                }
                self.0.catalog.clear_shared_remote(&chat_id);
            }

            for (chat_id, publisher) in desired {
                if active.contains_key(&chat_id) {
                    continue;
                }
                let stop = self.0.stop.child_token();
                let handle = if started
                    && let (Some(config), Some(peers)) = (config.clone(), peers.clone())
                {
                    let (tx, rx) = tokio::sync::mpsc::channel(64);
                    self.0
                        .router
                        .lock()
                        .unwrap()
                        .chat_outs
                        .insert(chat_id.clone(), tx);
                    Some(tokio::spawn(signaling::run_room_tracked(
                        config,
                        signaling::RoomTarget::SharedChat {
                            chat_id: chat_id.clone(),
                            publisher,
                        },
                        self.0.catalog.clone(),
                        peers,
                        rx,
                        stop.clone(),
                        self.0.signaling_wake.clone(),
                        self.signing_in(),
                        self.room_tracker(stop.clone()),
                    )))
                } else {
                    None
                };
                active.insert(
                    chat_id,
                    SharedChatTask {
                        publisher,
                        stop,
                        handle,
                    },
                );
            }
        }
        if (!removed_handles.is_empty() || !revoked_peers.is_empty())
            && tokio::runtime::Handle::try_current().is_ok()
        {
            tokio::spawn(async move {
                if let Some(peers) = peers {
                    for device in revoked_peers {
                        peers.remove(&device).await;
                    }
                }
                for handle in removed_handles {
                    let _ = handle.await;
                }
            });
        }
    }
    pub fn serve_streams(&self, prefix: &str, handler: Arc<dyn Connector>) {
        let mut streams = self.0.streams.lock().unwrap();
        streams.retain(|(existing, _)| existing != prefix);
        streams.push((prefix.to_owned(), handler));
    }
    pub async fn peer_ready(&self, device: &str) -> bool {
        match self.0.peers.get() {
            Some(peers) => peers.ready(device).await.is_some(),
            None => false,
        }
    }
    pub fn warm_peer(&self, device: &str) {
        let Some(peers) = self.0.peers.get().cloned() else {
            return;
        };
        let device = device.to_owned();
        tokio::spawn(async move {
            if let Err(error) = peers.connect(&device).await {
                tracing::debug!(%error, "direct connection warm-up failed");
            }
        });
    }
    pub async fn open_peer_stream(
        &self,
        device: &str,
        service: &str,
    ) -> anyhow::Result<mux::Stream> {
        let peers = self.0.peers.get().cloned().ok_or_else(|| {
            anyhow::anyhow!("Direct connections to other devices aren't available")
        })?;
        peers.open(device, service, false).await
    }
    pub fn catalog(&self) -> &Catalog {
        &self.0.catalog
    }
    pub fn rescan(&self) {
        self.0.scan_wake.notify_one();
    }
    pub fn callback_routes(&self) -> CallbackRoutes {
        self.0.callback_routes.clone()
    }
    pub async fn open_login_tunnel(
        &self,
        login_id: &str,
        device: &str,
        port: u16,
        lifetime: Duration,
    ) -> anyhow::Result<()> {
        if self.0.callback_tunnels.contains(login_id) {
            return Ok(());
        }
        let peers = self.0.peers.get().cloned().ok_or_else(|| {
            anyhow::anyhow!(
                "Direct connections to other devices aren't available yet — try again in a moment."
            )
        })?;
        let device = device.to_owned();
        let service = login::service_id(login_id);
        let open: login::Opener = Arc::new(move || {
            let (peers, device, service) = (peers.clone(), device.clone(), service.clone());
            Box::pin(
                async move { Ok(Box::new(peers.open(&device, &service, false).await?) as BoxIo) },
            )
        });
        let forwarder = CallbackForwarder::bind(port, lifetime, open).await?;
        self.0.callback_tunnels.insert(login_id, forwarder);
        self.0.signaling_wake.notify_one();
        Ok(())
    }
    pub fn close_login_tunnel(&self, login_id: &str) {
        self.0.callback_tunnels.close(login_id);
    }
    fn signing_in(&self) -> signaling::SigningIn {
        let (routes, tunnels) = (
            self.0.callback_routes.clone(),
            self.0.callback_tunnels.clone(),
        );
        Arc::new(move || routes.any_live() || tunnels.any_live())
    }
    pub async fn start(
        &self,
        projects: Projects,
        signaling: Option<signaling::Config>,
    ) -> std::io::Result<()> {
        let connector = Arc::new(LocalConnector {
            catalog: self.0.catalog.clone(),
            callback_routes: self.0.callback_routes.clone(),
            streams: self.0.streams.clone(),
            scan_wake: self.0.scan_wake.clone(),
            router: self.0.router.clone(),
        });
        let mut tasks = lock(&self.0.tasks);
        if tasks.started || tasks.closed || self.0.stop.is_cancelled() {
            return Ok(());
        }
        let local = match mux::local(connector.clone(), self.0.stop.child_token()) {
            Ok(local) => {
                if tasks.closed || self.0.stop.is_cancelled() {
                    local.close();
                    return Ok(());
                }
                local
            }
            Err(error) => {
                if tasks.closed || self.0.stop.is_cancelled() {
                    return Ok(());
                }
                return Err(error);
            }
        };
        let (peers, output) = Peers::new(
            self.0.catalog.device_id().into(),
            connector,
            self.0.stop.child_token(),
        );
        let _ = self.0.peers.set(peers.clone());
        let router = proxy::Router {
            catalog: self.0.catalog.clone(),
            local,
            peers: peers.clone(),
        };
        let proxy_catalog = self.0.catalog.clone();
        let proxy_stop = self.0.stop.clone();
        let listener_task = tokio::spawn(async move {
            loop {
                let binding = tokio::select! {
                    _ = proxy_stop.cancelled() => break,
                    binding = serve_proxy(router.clone(), &proxy_stop) => binding,
                };
                match binding {
                    Ok((port, tasks)) => {
                        proxy_catalog.set_proxy_status(port, None);
                        for task in tasks {
                            let _ = task.await;
                        }
                        break;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "local previews could not start; retrying");
                        proxy_catalog.set_proxy_status(
                            cielon_proto::PREVIEW_PROXY_PORT,
                            Some(format!("Local previews could not start: {error}")),
                        )
                    }
                }
                tokio::select! { _ = proxy_stop.cancelled() => break, _ = tokio::time::sleep(Duration::from_secs(2)) => {} }
            }
        });
        tasks.handles.push(listener_task);
        let catalog = self.0.catalog.clone();
        let stop = self.0.stop.clone();
        let wake = self.0.scan_wake.clone();
        let scanner = tokio::spawn(async move {
            let mut memory = ProbeMemory::default();
            let mut origins = discovery::Origins::default();
            let mut pace = ScanPace::default();
            loop {
                let memory = &mut memory;
                let origins = &mut origins;
                let scan = async {
                    let projects = projects.clone();
                    let taken = std::mem::take(origins);
                    let scanned = tokio::task::spawn_blocking(move || {
                        let mut origins = taken;
                        (candidates(projects(), &mut origins), origins)
                    })
                    .await;
                    let (candidates, active) = match scanned {
                        Ok((Some(scanned), kept)) => {
                            *origins = kept;
                            scanned
                        }
                        Ok((None, kept)) => {
                            *origins = kept;
                            tracing::debug!(
                                "preview scan could not read processes; keeping the last result"
                            );
                            return (Activity { live: true, owned: None }, None, false);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "preview scan failed; keeping the last result");
                            return (Activity { live: true, owned: None }, None, false);
                        }
                    };
                    let pending_retries = origins.has_pending_retries();
                    let Planned {
                        known: mut servers,
                        probe,
                        settling_until,
                    } = memory.plan(candidates, Instant::now());
                    let probed: Vec<_> = stream::iter(probe)
                        .map(|(root, listener)| async move {
                            let http = discovery::is_http(listener.address).await;
                            (root, listener, http)
                        })
                        .buffer_unordered(12)
                        .collect()
                        .await;
                    let now = Instant::now();
                    for (root, listener, http) in probed {
                        memory.record(&listener, http, now);
                        if http {
                            servers.push((root, listener));
                        }
                    }
                    if let Err(error) = catalog.replace_local(servers) {
                        tracing::warn!(%error, "could not update preview services");
                    }
                    (active, settling_until, pending_retries)
                };
                let (activity, settling_until, pending_retries) = tokio::select! { _ = stop.cancelled() => break, scanned = scan => scanned };
                if !activity.active() && !pending_retries && settling_until.is_none() {
                    pace.reset();
                    tokio::select! { _ = stop.cancelled() => break, _ = wake.notified() => {} }
                    continue;
                }
                let mut wait = pace.next(activity);
                if pending_retries {
                    wait = wait.min(SCAN_CADENCE);
                }
                if let Some(until) = settling_until {
                    wait = wait.min(
                        until
                            .saturating_duration_since(Instant::now())
                            .max(SETTLED_RESCAN_MIN),
                    );
                }
                if wait <= SCAN_CADENCE {
                    tokio::select! { _ = stop.cancelled() => break, _ = tokio::time::sleep(wait) => {} }
                } else {
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = tokio::time::sleep(wait) => {}
                        _ = wake.notified() => pace.reset(),
                    }
                }
            }
        });
        tasks.handles.push(scanner);
        if let Some(config) = signaling {
            *self.0.signaling_config.lock().unwrap() = Some(config.clone());
            let (org_tx, org_rx) = tokio::sync::mpsc::channel(64);
            self.0.router.lock().unwrap().org_out = Some(org_tx);

            let router = self.0.router.clone();
            let dispatch_stop = self.0.stop.clone();
            let mut output = output;
            tasks.handles.push(tokio::spawn(async move {
                loop {
                    let msg = tokio::select! {
                        _ = dispatch_stop.cancelled() => break,
                        msg = output.recv() => match msg {
                            Some(msg) => msg,
                            None => break,
                        },
                    };
                    let target_tx = lock(&router).route_outgoing(&msg.to);
                    if let Some(tx) = target_tx {
                        match tx.try_send(msg) {
                            Ok(()) => {}
                            Err(tokio::sync::mpsc::error::TrySendError::Full(dropped)) => {
                                tracing::debug!(
                                    to = %dropped.to,
                                    kind = %dropped.signal.kind,
                                    "dropping outgoing preview signal for stalled room channel"
                                );
                            }
                            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
                        }
                    }
                }
            }));

            let org_stop = self.0.stop.child_token();
            tasks.handles.push(tokio::spawn(signaling::run_room_tracked(
                config.clone(),
                signaling::RoomTarget::Org,
                self.0.catalog.clone(),
                peers.clone(),
                org_rx,
                org_stop.clone(),
                self.0.signaling_wake.clone(),
                self.signing_in(),
                self.room_tracker(org_stop),
            )));

            let mut shared = self.0.shared_chats.lock().unwrap();
            for (chat_id, entry) in shared.iter_mut() {
                if entry.handle.is_none() && !entry.stop.is_cancelled() {
                    let (tx, rx) = tokio::sync::mpsc::channel(64);
                    self.0
                        .router
                        .lock()
                        .unwrap()
                        .chat_outs
                        .insert(chat_id.clone(), tx);
                    entry.handle = Some(tokio::spawn(signaling::run_room_tracked(
                        config.clone(),
                        signaling::RoomTarget::SharedChat {
                            chat_id: chat_id.clone(),
                            publisher: entry.publisher,
                        },
                        self.0.catalog.clone(),
                        peers.clone(),
                        rx,
                        entry.stop.clone(),
                        self.0.signaling_wake.clone(),
                        self.signing_in(),
                        self.room_tracker(entry.stop.clone()),
                    )));
                }
            }
        }
        tasks.started = true;
        Ok(())
    }
    pub fn stop(&self) {
        self.0.stop.cancel();
        lock(&self.0.tasks).closed = true;
        {
            let mut router = lock(&self.0.router);
            router.org_out = None;
            router.chat_outs.clear();
            router.peers.clear();
        }
        self.0.catalog.clear_remote();
    }
    pub async fn shutdown(&self) {
        self.stop();
        let handles = {
            let mut tasks = self.0.tasks.lock().unwrap();
            tasks.closed = true;
            std::mem::take(&mut tasks.handles)
        };
        let shared_handles: Vec<_> = {
            let mut shared = self.0.shared_chats.lock().unwrap();
            shared
                .drain()
                .filter_map(|(_, mut entry)| {
                    entry.stop.cancel();
                    entry.handle.take()
                })
                .collect()
        };
        for task in handles.into_iter().chain(shared_handles) {
            let _ = task.await;
        }
        if let Some(peers) = self.0.peers.get() {
            peers.clear().await;
        }
    }
}
struct LocalConnector {
    catalog: Catalog,
    callback_routes: CallbackRoutes,
    streams: StreamServices,
    scan_wake: Arc<tokio::sync::Notify>,
    router: Arc<Mutex<SignalingRouter>>,
}
#[async_trait::async_trait]
impl Connector for LocalConnector {
    async fn connect(&self, id: &str) -> anyhow::Result<BoxIo> {
        self.connect_from(None, id).await
    }
    async fn connect_from(&self, peer: Option<&str>, id: &str) -> anyhow::Result<BoxIo> {
        let handler = self
            .streams
            .lock()
            .unwrap()
            .iter()
            .find(|(prefix, _)| id.starts_with(prefix.as_str()))
            .map(|(_, handler)| handler.clone());
        if let Some(handler) = handler {
            let allowed = peer.is_some_and(|p| self.router.lock().unwrap().is_org_peer(p));
            anyhow::ensure!(
                allowed,
                "stream service is only reachable from the owner's devices"
            );
            return handler.connect_from(peer, id).await;
        }
        if id.starts_with(login::SERVICE_PREFIX) {
            let allowed = peer.is_some_and(|p| self.router.lock().unwrap().is_org_peer(p));
            anyhow::ensure!(
                allowed,
                "sign-in callbacks are only reachable from the owner's devices"
            );
            let port = self
                .callback_routes
                .target(peer, id)
                .unwrap_or_else(|| Err(anyhow::anyhow!("no sign-in is waiting for this callback")))?;
            return CallbackRoutes::connect(port).await;
        }
        let route = self
            .catalog
            .local_route(id)
            .ok_or_else(|| anyhow::anyhow!("preview service stopped"))?;
        if let Some(peer) = peer {
            let allowed = {
                let router = self.router.lock().unwrap();
                router.is_org_peer(peer)
                    || route
                        .service
                        .chat_id
                        .as_deref()
                        .is_some_and(|chat_id| router.can_access_shared_chat(peer, chat_id))
            };
            anyhow::ensure!(allowed, "preview service is not shared with this device");
        }
        let (pid, started_at) = (route.listener.pid, route.listener.started_at);
        let valid =
            tokio::task::spawn_blocking(move || discovery::same_process(pid, started_at)).await?;
        if !valid {
            self.scan_wake.notify_one();
        }
        anyhow::ensure!(valid, "preview process changed; waiting for rediscovery");
        Ok(Box::new(
            tokio::net::TcpStream::connect(route.listener.address).await?,
        ))
    }
}


async fn serve_proxy(
    router: proxy::Router,
    stop: &CancellationToken,
) -> anyhow::Result<(u16, Vec<tokio::task::JoinHandle<()>>)> {
    match proxy::serve(router.clone(), cielon_proto::PREVIEW_PROXY_PORT, stop.child_token()).await {
        Err(error) if address_in_use(&error) => {
            tracing::info!(
                port = cielon_proto::PREVIEW_PROXY_PORT,
                "the preview proxy's port is taken; listening on another"
            );
            proxy::serve(router, 0, stop.child_token()).await
        }
        served => served,
    }
}

fn address_in_use(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::AddrInUse)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn listener(pid: u32, port: u16) -> discovery::Listener {
        discovery::Listener {
            pid,
            parent: 1,
            cwd: "/work/app".into(),
            args: vec!["node".into()],
            started_at: 1_000,
            address: ([127, 0, 0, 1], port).into(),
            zeron_owned: true,
            origin: Some("chat:chat".into()),
            chat_id: Some("chat".into()),
            signing_in: false,
            test_run: false,
        }
    }
    fn at(t0: Instant, secs: u64) -> Instant {
        t0 + Duration::from_secs(secs)
    }
    #[test]
    fn a_confirmed_http_server_is_never_probed_again() {
        let mut memory = ProbeMemory::default();
        let t0 = Instant::now();
        let planned = memory.plan(vec![((), listener(7, 8081))], t0);
        assert!(planned.known.is_empty() && planned.probe.is_empty(), "settling");
        let planned = memory.plan(vec![((), listener(7, 8081))], at(t0, 3));
        assert!(planned.known.is_empty());
        assert_eq!(planned.probe.len(), 1);
        memory.record(&planned.probe[0].1, true, at(t0, 3));
        for cycle in 2..1_000u64 {
            let now = at(t0, 2 * cycle);
            let planned = memory.plan(vec![((), listener(7, 8081))], now);
            assert_eq!(planned.known.len(), 1, "cycle {cycle} must reuse the verdict");
            assert!(planned.probe.is_empty(), "cycle {cycle} must not send a request");
            assert_eq!(planned.settling_until, None);
        }
    }
    #[test]
    fn non_http_listeners_back_off_and_reused_ports_are_probed_afresh() {
        let mut memory = ProbeMemory::default();
        let t0 = Instant::now();
        let probe = |memory: &mut ProbeMemory, pid, secs| {
            memory.plan(vec![((), listener(pid, 8081))], at(t0, secs)).probe
        };
        assert!(probe(&mut memory, 7, 0).is_empty(), "settling");
        let probed = probe(&mut memory, 7, 3);
        assert_eq!(probed.len(), 1);
        memory.record(&probed[0].1, false, at(t0, 3));
        assert!(probe(&mut memory, 7, 5).is_empty(), "the very next cycle is skipped");
        let probed = probe(&mut memory, 7, 8);
        assert_eq!(probed.len(), 1, "retried after the initial backoff");
        memory.record(&probed[0].1, false, at(t0, 8));
        assert!(probe(&mut memory, 7, 13).is_empty(), "backoff doubled");
        assert!(probe(&mut memory, 8, 13).is_empty(), "a new listener settles first");
        let probed = probe(&mut memory, 8, 16);
        assert_eq!(probed.len(), 1);
        memory.record(&probed[0].1, true, at(t0, 16));
        assert!(probe(&mut memory, 7, 17).is_empty());
        let planned = memory.plan(vec![((), listener(7, 8081))], at(t0, 20));
        assert!(planned.known.is_empty());
        assert_eq!(planned.probe.len(), 1);
    }
    #[test]
    fn listeners_are_probed_only_once_they_have_stayed_up() {
        let t0 = Instant::now();
        let mut memory = ProbeMemory::default();
        let planned = memory.plan(vec![((), listener(7, 8081))], at(t0, 60));
        assert!(planned.probe.is_empty());
        assert_eq!(planned.settling_until, Some(at(t0, 60) + PROBE_SETTLE));
        let mut memory = ProbeMemory::default();
        for secs in [0, 2] {
            assert!(memory.plan(vec![((), listener(7, 8081))], at(t0, secs)).probe.is_empty());
        }
        let planned = memory.plan(Vec::<((), _)>::new(), at(t0, 4));
        assert!(planned.probe.is_empty() && planned.settling_until.is_none());
        assert!(memory.plan(vec![((), listener(7, 8081))], at(t0, 6)).probe.is_empty());
        assert!(memory.plan(vec![((), listener(7, 8081))], at(t0, 8)).probe.is_empty());
        assert_eq!(memory.plan(vec![((), listener(7, 8081))], at(t0, 9)).probe.len(), 1);
        let mut memory = ProbeMemory::default();
        memory.plan(vec![((), listener(7, 8081))], t0);
        let both = || vec![((), listener(7, 8081)), ((), listener(9, 8082))];
        let planned = memory.plan(both(), at(t0, 2));
        assert_eq!(planned.settling_until, Some(t0 + PROBE_SETTLE));
        let planned = memory.plan(both(), t0 + PROBE_SETTLE - Duration::from_millis(1));
        assert!(planned.probe.is_empty());
        let planned = memory.plan(both(), t0 + PROBE_SETTLE);
        assert_eq!(planned.probe.len(), 1);
        assert_eq!(planned.probe[0].1.pid, 7);
        assert_eq!(planned.settling_until, Some(at(t0, 2) + PROBE_SETTLE));
        assert!(PROBE_SETTLE > SCAN_CADENCE, "never the scan right after the first sighting");
    }
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    fn python_command() -> std::process::Command {
        static BIN: std::sync::OnceLock<(&'static str, &'static [&'static str])> =
            std::sync::OnceLock::new();
        let (program, args) = BIN.get_or_init(|| {
            #[cfg(windows)]
            let candidates: &[(&str, &[&str])] = &[
                ("python", &[]),
                ("python3", &[]),
                ("py", &["-3"]),
            ];
            #[cfg(not(windows))]
            let candidates: &[(&str, &[&str])] = &[("python3", &[]), ("python", &[])];
            for &(program, args) in candidates {
                if std::process::Command::new(program)
                    .args(args)
                    .arg("--version")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
                {
                    return (program, args);
                }
            }
            panic!("no working python interpreter found");
        });
        let mut command = std::process::Command::new(program);
        command.args(*args);
        command
    }
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[test]
    fn a_chats_server_is_found_and_nothing_alive_parks_the_scan() {
        let folder = tempfile::tempdir().unwrap();
        let chat = format!("idle-test-{}", std::process::id());
        let scope = |live| Scope {
            chats: vec![(chat.clone(), folder.path().to_path_buf())],
            terminals: HashMap::new(),
            reserved_ports: HashSet::new(),
            live,
        };
        let mut origins = discovery::Origins::default();
        let (found, active) = candidates(scope(false), &mut origins).unwrap();
        assert!(found.is_empty());
        assert!(!active.active(), "nothing of this chat runs: nothing to scan for");
        let (_, active) = candidates(scope(true), &mut origins).unwrap();
        assert!(active.active(), "a live run keeps the cadence before its process exists");

        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut child = python_command()
            .args([
                "-c",
                "import socket,sys,time\ns=socket.socket()\ns.bind(('127.0.0.1',0))\ns.listen()\nprint(s.getsockname()[1],flush=True)\ntime.sleep(60)",
            ])
            .current_dir(folder.path())
            .env(cielon_proto::ORIGIN_ENV, cielon_proto::chat_origin(&chat))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let server = Kill(child);
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(stdout), &mut line).unwrap();
        let port: u16 = line.trim().parse().unwrap();
        let (found, active) = candidates(scope(false), &mut origins).unwrap();
        assert!(active.active() && !active.live, "a process the chat started is alive");
        let (_, again) = candidates(scope(false), &mut origins).unwrap();
        assert_eq!(again, active, "the same process, listening the same: unchanged");
        assert!(
            found.iter().any(|(_, l)| l.address.port() == port
                && l.pid == server.0.id()
                && l.chat_id.as_deref() == Some(chat.as_str())),
            "the chat's server is listed: {:?}",
            found.iter().map(|(_, l)| (l.pid, l.address)).collect::<Vec<_>>()
        );
        drop(server);
        let (found, active) = candidates(scope(false), &mut origins).unwrap();
        assert!(found.is_empty() && !active.active(), "gone with its process");
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_test_runs_fixture_server_is_never_a_candidate() {
        let folder = tempfile::tempdir().unwrap();
        let chat = format!("fixture-test-{}", std::process::id());
        let scope = || Scope {
            chats: vec![(chat.clone(), folder.path().to_path_buf())],
            terminals: HashMap::new(),
            reserved_ports: HashSet::new(),
            live: true,
        };
        struct Kill(std::process::Child);
        impl Drop for Kill {
            fn drop(&mut self) {
                drop(self.0.stdin.take());
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let server = |runner: &str| {
            let mut child = std::process::Command::new("bash")
                .args([
                    "-c",
                    r#"(exec -a "$RUNNER" bash -c 'python3 -c "$SERVER"; true'); true"#,
                ])
                .env("RUNNER", runner)
                .env(
                    "SERVER",
                    "import socket,sys\ns=socket.socket()\ns.bind(('127.0.0.1',0))\ns.listen()\nprint(s.getsockname()[1],flush=True)\nsys.stdin.read()",
                )
                .current_dir(folder.path())
                .env(cielon_proto::ORIGIN_ENV, cielon_proto::chat_origin(&chat))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = child.stdout.take().unwrap();
            let mut line = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(stdout), &mut line).unwrap();
            (Kill(child), line.trim().parse::<u16>().unwrap())
        };
        let (_dev, dev_port) = server("bash");
        let (_fixture, fixture_port) = server("vitest");
        let mut origins = discovery::Origins::default();
        let (found, _) = candidates(scope(), &mut origins).unwrap();
        let ports: Vec<u16> = found.iter().map(|(_, l)| l.address.port()).collect();
        assert!(ports.contains(&dev_port), "the dev server is listed: {ports:?}");
        assert!(!ports.contains(&fixture_port), "the fixture is not: {ports:?}");
    }
    #[test]
    fn scans_slow_down_only_while_what_runs_is_unchanged() {
        let warm = Activity { live: false, owned: Some(1) };
        let mut pace = ScanPace::default();
        assert_eq!(pace.next(warm), SCAN_CADENCE, "first sight of it");
        let waits: Vec<_> = (0..6).map(|_| pace.next(warm).as_secs()).collect();
        assert_eq!(waits, [4, 8, 16, 30, 30, 30]);
        assert_eq!(pace.next(Activity { live: false, owned: Some(2) }), SCAN_CADENCE);
        assert_eq!(pace.next(Activity { live: false, owned: Some(2) }).as_secs(), 4);
        let live = Activity { live: true, owned: Some(2) };
        for _ in 0..5 {
            assert_eq!(pace.next(live), SCAN_CADENCE);
        }
        assert_eq!(pace.next(warm), SCAN_CADENCE);
        assert_eq!(pace.next(warm).as_secs(), 4);
        pace.reset();
        assert_eq!(pace.next(warm), SCAN_CADENCE);
    }
    #[test]
    fn backoff_is_capped() {
        let mut memory = ProbeMemory::default();
        let mut now = Instant::now();
        memory.plan(vec![((), listener(7, 8081))], now);
        for _ in 0..20 {
            memory.record(&listener(7, 8081), false, now);
            now += NOT_HTTP_MAX_BACKOFF;
        }
        let probe = memory.plan(vec![((), listener(7, 8081))], now).probe;
        assert_eq!(probe.len(), 1, "still retried once per max backoff");
    }
    #[tokio::test]
    async fn start_after_stop_exits_cleanly_without_spawning_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let service = PreviewService::new(
            dir.path().join("names.json"),
            "dev".into(),
            "Dev".into(),
        )
        .unwrap();
        service.stop();
        service
            .start(Arc::new(Scope::default), None)
            .await
            .unwrap();
        assert!(service.0.tasks.lock().unwrap().handles.is_empty());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_start_and_shutdown_leaves_no_unjoined_tasks() {
        for _ in 0..8 {
            let dir = tempfile::tempdir().unwrap();
            let service = PreviewService::new(
                dir.path().join("names.json"),
                "dev".into(),
                "Dev".into(),
            )
            .unwrap();
            let starter = service.clone();
            let stopper = service.clone();
            let start_task = tokio::spawn(async move {
                let _ = starter.start(Arc::new(Scope::default), None).await;
            });
            let stop_task = tokio::spawn(async move {
                stopper.shutdown().await;
            });
            start_task.await.unwrap();
            stop_task.await.unwrap();
            let registry = service.0.tasks.lock().unwrap();
            assert!(registry.closed);
            assert!(registry.handles.is_empty());
        }
    }
    #[cfg(unix)]
    #[test]
    fn start_on_shutting_down_runtime_returns_error_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let service = PreviewService::new(
            dir.path().join("names.json"),
            "dev".into(),
            "Dev".into(),
        )
        .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let handle = rt.handle().clone();
        drop(rt);
        let _guard = handle.enter();
        let result = futures::executor::block_on(service.start(Arc::new(Scope::default), None));
        assert!(result.is_err());
        assert!(!service.0.tasks.lock().unwrap().started);
        let barrier = std::sync::Barrier::new(2);
        let (r1, r2) = std::thread::scope(|scope| {
            let t1 = scope.spawn(|| {
                let _guard = handle.enter();
                barrier.wait();
                futures::executor::block_on(service.start(Arc::new(Scope::default), None))
            });
            let t2 = scope.spawn(|| {
                let _guard = handle.enter();
                barrier.wait();
                futures::executor::block_on(service.start(Arc::new(Scope::default), None))
            });
            (t1.join().unwrap(), t2.join().unwrap())
        });
        assert!(r1.is_err());
        assert!(r2.is_err());
        assert!(!service.0.tasks.lock().unwrap().started);
    }

    #[tokio::test]
    async fn sync_shared_chats_uses_per_chat_routes_without_viewer_catalog_advertisement() {
        use futures::{SinkExt, StreamExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message as WsMessage;
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

        struct StaticToken;
        #[async_trait::async_trait]
        impl signaling::TokenSource for StaticToken {
            async fn token(&self) -> anyhow::Result<String> {
                Ok("tok-1".into())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_uris: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let viewer_sent_catalog = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen_srv = seen_uris.clone();
        let viewer_cat_srv = viewer_sent_catalog.clone();
        let viewer_done = Arc::new(tokio::sync::Notify::new());
        let viewer_done_srv = viewer_done.clone();

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let seen_srv = seen_srv.clone();
                let viewer_cat_srv = viewer_cat_srv.clone();
                let viewer_done_srv = viewer_done_srv.clone();
                tokio::spawn(async move {
                    let captured = Arc::new(Mutex::new(String::new()));
                    let captured_cb = captured.clone();
                    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(
                        stream,
                        move |req: &Request, resp: Response| {
                            *captured_cb.lock().unwrap() = req.uri().to_string();
                            Ok(resp)
                        },
                    )
                    .await
                    else {
                        return;
                    };
                    let uri = captured.lock().unwrap().clone();
                    seen_srv.lock().unwrap().push(uri.clone());

                    if uri.starts_with("/preview/chat/chat-view/ws") {
                        let remote_svc = cielon_proto::PreviewService {
                            id: "svc-remote".into(),
                            project_id: "p1".into(),
                            project_name: "p1".into(),
                            project_cwd: "/work/app".into(),
                            device_id: "host-peer".into(),
                            device_name: "Peer".into(),
                            hostname: "peer.app.localhost".into(),
                            port: 4000,
                            pid: 99,
                            started_at: 10,
                            name: "Vite".into(),
                            process: "vite".into(),
                            cwd: "/work/app".into(),
                            zeron_owned: true,
                            chat_id: Some("chat-view".into()),
                        };
                        let _ = ws
                            .send(WsMessage::Text(
                                serde_json::json!({
                                    "type": "catalog",
                                    "device": "host-peer",
                                    "services": [remote_svc]
                                })
                                .to_string(),
                            ))
                            .await;
                        // Give client a moment to make sure viewer never advertises a catalog frame.
                        tokio::select! {
                            msg = ws.next() => {
                                if let Some(Ok(WsMessage::Text(text))) = msg
                                    && text.contains("\"catalog\"")
                                {
                                    viewer_cat_srv.store(true, std::sync::atomic::Ordering::SeqCst);
                                }
                            }
                            _ = tokio::time::sleep(Duration::from_millis(80)) => {}
                        }
                        viewer_done_srv.notify_one();
                    }
                    while ws.next().await.is_some() {}
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let service = PreviewService::new(
            dir.path().join("names.json"),
            "dev-local".into(),
            "Local".into(),
        )
        .unwrap();
        service
            .start(
                Arc::new(Scope::default),
                Some(signaling::Config {
                    edge_url: format!("http://{addr}"),
                    org_id: "org-1".into(),
                    tokens: Arc::new(StaticToken),
                }),
            )
            .await
            .unwrap();
        service.sync_shared_chats(vec![
            ("chat-pub".into(), true),
            ("chat-view".into(), false),
        ]);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let uris = seen_uris.lock().unwrap().clone();
                let has_org = uris.iter().any(|u| u == "/preview/org-1/ws?device=dev-local");
                let has_pub = uris
                    .iter()
                    .any(|u| u == "/preview/chat/chat-pub/ws?device=dev-local&role=publisher");
                let has_view = uris
                    .iter()
                    .any(|u| u == "/preview/chat/chat-view/ws?device=dev-local");
                let has_remote_svc = service
                    .catalog()
                    .snapshot()
                    .services
                    .iter()
                    .any(|s| s.id == "svc-remote" && s.chat_id.as_deref() == Some("chat-view"));
                if has_org && has_pub && has_view && has_remote_svc {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("org + publisher + viewer per-chat routes connected and populated remote service");

        let _ = tokio::time::timeout(Duration::from_secs(1), viewer_done.notified()).await;
        assert!(
            !viewer_sent_catalog.load(std::sync::atomic::Ordering::SeqCst),
            "viewer per-chat socket must never send catalog frames"
        );

        service.sync_shared_chats(Vec::new());
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if service.catalog().snapshot().services.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("removing shared chat clears its remote catalog");

        service.shutdown().await;
        server.abort();
    }

    #[tokio::test]
    async fn shared_chat_guest_cannot_open_term_stream_or_login_callback_while_org_peer_can() {
        use tokio::net::TcpListener;

        struct EchoStream;
        #[async_trait::async_trait]
        impl Connector for EchoStream {
            async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
                let (ours, _theirs) = tokio::io::duplex(1024);
                Ok(Box::new(ours))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let catalog =
            Catalog::open(dir.path().join("names.json"), "host".into(), "Host".into()).unwrap();
        let callback_server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let callback_port = callback_server.local_addr().unwrap().port();
        let accept_task = tokio::spawn(async move {
            let _ = callback_server.accept().await;
        });

        let callback_routes = CallbackRoutes::default();
        callback_routes.register("login-1", callback_port, "owner-laptop", Duration::from_secs(60));
        callback_routes.register("login-guest", callback_port, "guest", Duration::from_secs(60));

        let streams: StreamServices = Arc::new(Mutex::new(vec![(
            "term:".to_owned(),
            Arc::new(EchoStream) as Arc<dyn Connector>,
        )]));
        let router = Arc::new(Mutex::new(SignalingRouter::default()));
        {
            let mut state = router.lock().unwrap();
            let (tx, _rx) = tokio::sync::mpsc::channel(4);
            state.chat_outs.insert("chat-shared".into(), tx);
            assert_eq!(
                state.sight_peer(
                    "guest",
                    &signaling::RoomTarget::SharedChat {
                        chat_id: "chat-shared".into(),
                        publisher: true,
                    },
                    true,
                ),
                signaling::SightingAction::Allow
            );
            assert_eq!(
                state.sight_peer("owner-laptop", &signaling::RoomTarget::Org, true),
                signaling::SightingAction::Allow
            );
        }

        let connector = LocalConnector {
            catalog,
            callback_routes,
            streams,
            scan_wake: Arc::new(tokio::sync::Notify::new()),
            router,
        };

        assert!(
            connector.connect_from(Some("guest"), "term:t1").await.is_err(),
            "shared-chat guest must not reach serve_streams term:"
        );
        assert!(
            connector
                .connect_from(Some("guest"), &login::service_id("login-guest"))
                .await
                .is_err(),
            "shared-chat guest must not reach login callbacks"
        );
        assert!(
            connector
                .connect_from(Some("unknown"), "term:t1")
                .await
                .is_err(),
            "unknown peer must not reach serve_streams term:"
        );
        assert!(
            connector.connect_from(None, "term:t1").await.is_err(),
            "anonymous peer must not reach serve_streams term:"
        );
        assert!(
            connector
                .connect_from(Some("owner-laptop"), "term:t1")
                .await
                .is_ok(),
            "org peer can reach serve_streams term:"
        );
        assert!(
            connector
                .connect_from(Some("owner-laptop"), &login::service_id("login-1"))
                .await
                .is_ok(),
            "org peer can reach its registered login callback"
        );
        accept_task.abort();
    }

    #[tokio::test]
    async fn shared_chat_guest_cannot_connect_to_another_chats_local_route() {
        use tokio::net::TcpListener;

        let dir = tempfile::tempdir().unwrap();
        let catalog =
            Catalog::open(dir.path().join("names.json"), "host".into(), "Host".into()).unwrap();
        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend_addr = backend.local_addr().unwrap();
        let accept_task = tokio::spawn(async move {
            while let Ok((socket, _)) = backend.accept().await {
                drop(socket);
            }
        });

        let pid = std::process::id();
        let started_at = discovery::current_process_started_at();
        let make_listener = |cwd: &str, chat_id: Option<&str>| discovery::Listener {
            pid,
            parent: 1,
            cwd: cwd.into(),
            args: vec!["node".into(), "vite".into()],
            started_at,
            address: backend_addr,
            zeron_owned: true,
            origin: chat_id.map(|c| format!("chat:{c}")),
            chat_id: chat_id.map(str::to_owned),
            signing_in: false,
            test_run: false,
        };
        catalog
            .replace_local(vec![
                (
                    "/work/shared".into(),
                    make_listener("/work/shared", Some("chat-shared")),
                ),
                (
                    "/work/private".into(),
                    make_listener("/work/private", Some("chat-private")),
                ),
                (
                    "/work/unattached".into(),
                    make_listener("/work/unattached", None),
                ),
            ])
            .unwrap();
        let services = catalog.local_services();
        let shared_id = services
            .iter()
            .find(|s| s.chat_id.as_deref() == Some("chat-shared"))
            .unwrap()
            .id
            .clone();
        let private_id = services
            .iter()
            .find(|s| s.chat_id.as_deref() == Some("chat-private"))
            .unwrap()
            .id
            .clone();
        let unattached_id = services
            .iter()
            .find(|s| s.chat_id.is_none())
            .unwrap()
            .id
            .clone();

        let router = Arc::new(Mutex::new(SignalingRouter::default()));
        {
            let mut state = router.lock().unwrap();
            let (tx1, _rx1) = tokio::sync::mpsc::channel(4);
            let (tx2, _rx2) = tokio::sync::mpsc::channel(4);
            state.chat_outs.insert("chat-shared".into(), tx1);
            state.chat_outs.insert("chat-viewed".into(), tx2);
            state.sight_peer(
                "guest",
                &signaling::RoomTarget::SharedChat {
                    chat_id: "chat-shared".into(),
                    publisher: true,
                },
                true,
            );
            state.sight_peer(
                "viewer-host",
                &signaling::RoomTarget::SharedChat {
                    chat_id: "chat-viewed".into(),
                    publisher: false,
                },
                false,
            );
            state.sight_peer("owner-laptop", &signaling::RoomTarget::Org, true);
        }

        let connector = LocalConnector {
            catalog,
            callback_routes: CallbackRoutes::default(),
            streams: StreamServices::default(),
            scan_wake: Arc::new(tokio::sync::Notify::new()),
            router,
        };

        assert!(
            connector
                .connect_from(Some("guest"), &shared_id)
                .await
                .is_ok(),
            "shared-chat guest can connect to its shared chat's local route"
        );
        assert!(
            connector
                .connect_from(Some("guest"), &private_id)
                .await
                .is_err(),
            "shared-chat guest must not connect to another chat's local route"
        );
        assert!(
            connector
                .connect_from(Some("guest"), &unattached_id)
                .await
                .is_err(),
            "shared-chat guest must not connect to a route without a chat_id"
        );
        assert!(
            connector
                .connect_from(Some("viewer-host"), &shared_id)
                .await
                .is_err(),
            "peer from a non-published shared chat must not reach local routes"
        );
        assert!(
            connector
                .connect_from(Some("owner-laptop"), &private_id)
                .await
                .is_ok(),
            "org peer can connect to private local routes"
        );
        assert!(
            connector.connect_from(None, &private_id).await.is_ok(),
            "local loopback proxy can connect to private local routes"
        );
        accept_task.abort();
    }

    #[test]
    fn multi_room_signaling_router_preserves_remaining_rooms_and_blocks_org_spoofing() {
        let mut router = SignalingRouter::default();
        let (org_tx, _org_rx) = tokio::sync::mpsc::channel(4);
        let (tx_a, _rx_a) = tokio::sync::mpsc::channel(4);
        let (tx_b, _rx_b) = tokio::sync::mpsc::channel(4);
        router.org_out = Some(org_tx);
        router.chat_outs.insert("chat-a".into(), tx_a);
        router.chat_outs.insert("chat-b".into(), tx_b);

        let room_a = signaling::RoomTarget::SharedChat {
            chat_id: "chat-a".into(),
            publisher: true,
        };
        let room_b = signaling::RoomTarget::SharedChat {
            chat_id: "chat-b".into(),
            publisher: true,
        };

        // Guest belongs to both chat-a and chat-b.
        assert_eq!(
            router.sight_peer("guest", &room_a, true),
            signaling::SightingAction::Allow
        );
        assert_eq!(
            router.sight_peer("guest", &room_b, true),
            signaling::SightingAction::Allow
        );
        assert!(router.can_access_shared_chat("guest", "chat-a"));
        assert!(router.can_access_shared_chat("guest", "chat-b"));
        assert!(!router.is_org_peer("guest"));

        // Revoking chat-a leaves guest authorized for chat-b without closing its peer.
        assert!(router.revoke_room(&room_a).is_empty());
        assert!(!router.can_access_shared_chat("guest", "chat-a"));
        assert!(router.can_access_shared_chat("guest", "chat-b"));
        assert!(router.route_outgoing("guest").is_some());

        // Revoking chat-b now revokes guest completely.
        assert_eq!(router.revoke_room(&room_b), vec!["guest".to_owned()]);
        assert!(!router.can_access_shared_chat("guest", "chat-b"));

        // An Org peer cannot be hijacked by a SharedChat signal with the same device id.
        assert_eq!(
            router.sight_peer("owner-device", &signaling::RoomTarget::Org, true),
            signaling::SightingAction::Allow
        );
        assert_eq!(
            router.sight_peer("owner-device", &room_b, true),
            signaling::SightingAction::Reject
        );
        assert!(router.is_org_peer("owner-device"));

        // A device previously sighted only in SharedChat must reset before promoting to Org.
        assert_eq!(
            router.sight_peer("spoofed", &room_b, true),
            signaling::SightingAction::Allow
        );
        assert_eq!(
            router.sight_peer("spoofed", &signaling::RoomTarget::Org, true),
            signaling::SightingAction::ResetThenAllow
        );
        assert!(!router.is_org_peer("spoofed"));
        assert!(!router.can_access_shared_chat("spoofed", "chat-b"));
        router.promote_org("spoofed");
        assert!(router.is_org_peer("spoofed"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn unsharing_a_shared_chat_closes_active_guest_peer_connection() {
        use futures::{SinkExt, StreamExt};
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::Message as WsMessage;
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

        struct StaticToken;
        #[async_trait::async_trait]
        impl signaling::TokenSource for StaticToken {
            async fn token(&self) -> anyhow::Result<String> {
                Ok("tok-1".into())
            }
        }

        struct MockTermConnector(Arc<AtomicBool>);
        #[async_trait::async_trait]
        impl Connector for MockTermConnector {
            async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
                self.0.store(true, Ordering::SeqCst);
                let (ours, _theirs) = tokio::io::duplex(1024);
                Ok(Box::new(ours))
            }
        }

        #[derive(Default)]
        struct MockRoom {
            peers: HashMap<String, tokio::sync::mpsc::UnboundedSender<String>>,
            catalogs: HashMap<String, serde_json::Value>,
        }

        let rooms: Arc<tokio::sync::Mutex<HashMap<String, MockRoom>>> = Default::default();
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws_addr = ws_listener.local_addr().unwrap();
        let rooms_srv = rooms.clone();
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = ws_listener.accept().await {
                let rooms_srv = rooms_srv.clone();
                tokio::spawn(async move {
                    let captured = Arc::new(Mutex::new((String::new(), String::new())));
                    let captured_cb = captured.clone();
                    let Ok(ws) = tokio_tungstenite::accept_hdr_async(
                        stream,
                        move |req: &Request, resp: Response| {
                            let path = req.uri().path().to_owned();
                            let device = req
                                .uri()
                                .query()
                                .unwrap_or_default()
                                .split('&')
                                .filter_map(|p| p.split_once('='))
                                .find_map(|(k, v)| (k == "device").then(|| v.to_owned()))
                                .unwrap_or_default();
                            *captured_cb.lock().unwrap() = (path, device);
                            Ok(resp)
                        },
                    )
                    .await
                    else {
                        return;
                    };
                    let (room_path, device) = captured.lock().unwrap().clone();
                    let (mut write, mut read) = ws.split();
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                    {
                        let mut map = rooms_srv.lock().await;
                        let room = map.entry(room_path.clone()).or_default();
                        for (other, services) in &room.catalogs {
                            if other != &device {
                                let _ = tx.send(
                                    serde_json::json!({
                                        "type": "catalog",
                                        "device": other,
                                        "services": services,
                                    })
                                    .to_string(),
                                );
                            }
                        }
                        room.peers.insert(device.clone(), tx.clone());
                    }
                    let writer = tokio::spawn(async move {
                        while let Some(text) = rx.recv().await {
                            if write.send(WsMessage::Text(text)).await.is_err() {
                                break;
                            }
                        }
                    });
                    while let Some(Ok(msg)) = read.next().await {
                        let WsMessage::Text(text) = msg else {
                            continue;
                        };
                        if text == "ping" {
                            let _ = tx.send("pong".into());
                            continue;
                        }
                        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                            continue;
                        };
                        match value["type"].as_str() {
                            Some("catalog") => {
                                let services = value["services"].clone();
                                let mut map = rooms_srv.lock().await;
                                let room = map.entry(room_path.clone()).or_default();
                                room.catalogs.insert(device.clone(), services.clone());
                                let out = serde_json::json!({
                                    "type": "catalog",
                                    "device": device,
                                    "services": services,
                                })
                                .to_string();
                                for (other, peer_tx) in &room.peers {
                                    if other != &device {
                                        let _ = peer_tx.send(out.clone());
                                    }
                                }
                            }
                            Some("signal") => {
                                let Some(to) = value["to"].as_str() else {
                                    continue;
                                };
                                let out = serde_json::json!({
                                    "type": "signal",
                                    "from": device,
                                    "signal": value["signal"],
                                })
                                .to_string();
                                let map = rooms_srv.lock().await;
                                if let Some(peer_tx) =
                                    map.get(&room_path).and_then(|r| r.peers.get(to))
                                {
                                    let _ = peer_tx.send(out);
                                }
                            }
                            _ => {}
                        }
                    }
                    let mut map = rooms_srv.lock().await;
                    if let Some(room) = map.get_mut(&room_path) {
                        room.peers.remove(&device);
                        room.catalogs.remove(&device);
                    }
                    writer.abort();
                });
            }
        });

        let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let backend_addr = backend.local_addr().unwrap();
        let backend_task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = backend.accept().await {
                tokio::spawn(async move {
                    let _ = socket.write_all(b"hello-shared").await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let host =
            PreviewService::new(dir.path().join("host.json"), "host".into(), "Host".into())
                .unwrap();
        let term_reached = Arc::new(AtomicBool::new(false));
        host.serve_streams("term:", Arc::new(MockTermConnector(term_reached.clone())));

        let pid = std::process::id();
        let started_at = discovery::current_process_started_at();
        let make_listener = |cwd: &str, chat_id: &str| discovery::Listener {
            pid,
            parent: 1,
            cwd: cwd.into(),
            args: vec!["node".into(), "vite".into()],
            started_at,
            address: backend_addr,
            zeron_owned: true,
            origin: Some(format!("chat:{chat_id}")),
            chat_id: Some(chat_id.into()),
            signing_in: false,
            test_run: false,
        };
        // Seed a placeholder so we can observe the initial empty scan finish and park.
        host.catalog()
            .replace_local(vec![(
                "/work/boot".into(),
                make_listener("/work/boot", "chat-boot"),
            )])
            .unwrap();
        let mut host_changes = host.catalog().subscribe();

        host.start(
            Arc::new(Scope::default),
            Some(signaling::Config {
                edge_url: format!("http://{ws_addr}"),
                org_id: "org-host".into(),
                tokens: Arc::new(StaticToken),
            }),
        )
        .await
        .unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            host_changes.wait_for(|s| s.services.is_empty()),
        )
        .await
        .expect("initial host scan parked")
        .unwrap();

        host.catalog()
            .replace_local(vec![
                (
                    "/work/shared".into(),
                    make_listener("/work/shared", "chat-shared"),
                ),
                (
                    "/work/private".into(),
                    make_listener("/work/private", "chat-private"),
                ),
            ])
            .unwrap();
        let host_services = host.catalog().local_services();
        let shared_svc_id = host_services
            .iter()
            .find(|s| s.chat_id.as_deref() == Some("chat-shared"))
            .unwrap()
            .id
            .clone();
        let private_svc_id = host_services
            .iter()
            .find(|s| s.chat_id.as_deref() == Some("chat-private"))
            .unwrap()
            .id
            .clone();
        host.sync_shared_chats(vec![("chat-shared".into(), true)]);

        let guest =
            PreviewService::new(dir.path().join("guest.json"), "guest".into(), "Guest".into())
                .unwrap();
        guest
            .start(
                Arc::new(Scope::default),
                Some(signaling::Config {
                    edge_url: format!("http://{ws_addr}"),
                    org_id: "org-guest".into(),
                    tokens: Arc::new(StaticToken),
                }),
            )
            .await
            .unwrap();
        guest.sync_shared_chats(vec![("chat-shared".into(), false)]);

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let svcs = guest.catalog().snapshot().services;
                if svcs.iter().any(|s| s.id == shared_svc_id) {
                    assert!(
                        !svcs.iter().any(|s| s.id == private_svc_id),
                        "private chat service must never be advertised to shared chat"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("guest received shared chat preview catalog");

        let mut stream = tokio::time::timeout(
            Duration::from_secs(20),
            guest.open_peer_stream("host", &shared_svc_id),
        )
        .await
        .expect("guest paired with host in time")
        .expect("guest opened shared chat preview stream");
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        assert_eq!(reply, "hello-shared");
        drop(stream);

        assert!(
            host.peer_ready("guest").await,
            "guest peer connection should be active on host"
        );
        assert!(
            guest.open_peer_stream("host", "term:t1").await.is_err(),
            "shared-chat guest must be blocked from opening term: over live DataChannel"
        );
        assert!(!term_reached.load(Ordering::SeqCst));
        assert!(
            guest
                .open_peer_stream("host", &private_svc_id)
                .await
                .is_err(),
            "shared-chat guest must be blocked from private chat route over live DataChannel"
        );

        host.sync_shared_chats(Vec::new());
        tokio::time::timeout(Duration::from_secs(5), async {
            while host.peer_ready("guest").await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("unsharing the chat actively closed the guest peer DataChannel");

        guest.shutdown().await;
        host.shutdown().await;
        backend_task.abort();
        server.abort();
    }

    #[test]
    fn reset_then_allow_blocks_interleaving_shared_chat_and_revocation_cancels_promotion() {
        let mut router = SignalingRouter::default();
        let (org_tx, _org_rx) = tokio::sync::mpsc::channel(4);
        let (chat_tx, _chat_rx) = tokio::sync::mpsc::channel(4);
        router.org_out = Some(org_tx);
        router.chat_outs.insert("chat-1".into(), chat_tx);
        let shared = signaling::RoomTarget::SharedChat {
            chat_id: "chat-1".into(),
            publisher: true,
        };

        // 1. Device starts in SharedChat.
        assert_eq!(
            router.sight_peer("dev", &shared, true),
            signaling::SightingAction::Allow
        );
        assert!(router.allows_signal("dev", &shared));

        // 2. Org sightings require tearing down the prior SharedChat peer first.
        assert_eq!(
            router.sight_peer("dev", &signaling::RoomTarget::Org, true),
            signaling::SightingAction::ResetThenAllow
        );
        assert!(!router.is_org_peer("dev"));
        assert!(!router.allows_signal("dev", &shared));
        assert!(!router.allows_signal("dev", &signaling::RoomTarget::Org));
        assert!(router.route_outgoing("dev").is_none());

        // 3. Interleaving SharedChat signal/catalog MUST be rejected while promoting_org is active!
        assert_eq!(
            router.sight_peer("dev", &shared, true),
            signaling::SightingAction::Reject
        );
        assert_eq!(
            router.sight_peer("dev", &shared, false),
            signaling::SightingAction::Reject
        );
        assert!(!router.can_access_shared_chat("dev", "chat-1"));

        // 4. A second Org sighting before promote_org completes also returns ResetThenAllow
        //    rather than prematurely flipping org=true.
        assert_eq!(
            router.sight_peer("dev", &signaling::RoomTarget::Org, true),
            signaling::SightingAction::ResetThenAllow
        );
        assert!(!router.is_org_peer("dev"));

        // 5. Completing promotion atomically grants org=true with zero shared chats.
        assert!(router.promote_org("dev"));
        assert!(router.is_org_peer("dev"));
        assert!(router.allows_signal("dev", &signaling::RoomTarget::Org));
        assert!(!router.allows_signal("dev", &shared));

        // 6. If Org room is revoked DURING promotion, stale promote_org must return false!
        assert_eq!(
            router.revoke_room(&signaling::RoomTarget::Org),
            vec!["dev".to_owned()]
        );
        assert_eq!(
            router.sight_peer("dev", &shared, true),
            signaling::SightingAction::Allow
        );
        assert_eq!(
            router.sight_peer("dev", &signaling::RoomTarget::Org, true),
            signaling::SightingAction::ResetThenAllow
        );
        assert_eq!(
            router.revoke_room(&signaling::RoomTarget::Org),
            vec!["dev".to_owned()]
        );
        assert!(
            !router.promote_org("dev"),
            "revoked Org room must prevent stale promote_org from setting org=true"
        );
        assert!(!router.is_org_peer("dev"));
    }

    #[test]
    fn org_revocation_closes_dual_room_peer_while_retaining_shared_chat_scope() {
        let mut router = SignalingRouter::default();
        let (org_tx, _org_rx) = tokio::sync::mpsc::channel(4);
        let (chat_tx, _chat_rx) = tokio::sync::mpsc::channel(4);
        router.org_out = Some(org_tx);
        router.chat_outs.insert("chat-1".into(), chat_tx);
        let shared = signaling::RoomTarget::SharedChat {
            chat_id: "chat-1".into(),
            publisher: true,
        };

        // Dual-room peer: Org + SharedChat catalog sighting.
        assert_eq!(
            router.sight_peer("dual", &signaling::RoomTarget::Org, true),
            signaling::SightingAction::Allow
        );
        assert_eq!(
            router.sight_peer("dual", &shared, false),
            signaling::SightingAction::Allow
        );
        assert!(router.is_org_peer("dual"));
        assert!(router.can_access_shared_chat("dual", "chat-1"));

        // Revoking Org MUST return "dual" so its active org-privileged peer is closed immediately,
        // while keeping its shared-chat membership for fresh shared-chat re-pairing.
        assert_eq!(
            router.revoke_room(&signaling::RoomTarget::Org),
            vec!["dual".to_owned()]
        );
        assert!(!router.is_org_peer("dual"));
        assert!(router.can_access_shared_chat("dual", "chat-1"));
        assert!(router.route_outgoing("dual").is_some());
    }

    #[tokio::test]
    async fn stop_before_start_and_sync_shared_chats_after_stop_spawn_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let service = PreviewService::new(
            dir.path().join("names.json"),
            "dev".into(),
            "Dev".into(),
        )
        .unwrap();
        service.sync_shared_chats(vec![("chat-before".into(), true)]);
        service.stop();
        service.start(Arc::new(Scope::default), None).await.unwrap();
        service.sync_shared_chats(vec![("chat-after".into(), true)]);

        let tasks = lock(&service.0.tasks);
        assert!(tasks.closed);
        assert!(!tasks.started);
        assert!(tasks.handles.is_empty());
        assert!(service.0.peers.get().is_none());
        assert!(lock(&service.0.shared_chats).is_empty());
    }
}
