use crate::mux::{Connector, Mux, PeerScoped, Stream, Transport};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder,
        RTCIceCandidateInit, RTCIceCandidateType, RTCIceGatheringState, RTCIceServer,
        RTCPeerConnectionIceEvent,
        RTCPeerConnectionState, RTCSessionDescription, SettingEngine,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Signal {
    pub kind: String,
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sdp: Option<RTCSessionDescription>,
}
#[derive(Clone)]
pub struct OutgoingSignal {
    pub to: String,
    pub signal: Signal,
}
struct Peer {
    session: String,
    initiator: bool,
    pc: Arc<dyn PeerConnection>,
    ready: watch::Receiver<Option<Mux>>,
    gathered: watch::Receiver<bool>,
    stop: CancellationToken,
}
impl Peer {
    fn is_open(&self) -> bool {
        !self.stop.is_cancelled() && self.ready.borrow().as_ref().is_some_and(|mux| !mux.is_closed())
    }
    fn is_dead(&self) -> bool {
        self.stop.is_cancelled() || self.ready.borrow().as_ref().is_some_and(Mux::is_closed)
    }
    async fn close(&self) {
        self.stop.cancel();
        let _ = self.pc.close().await;
    }
}

fn prune_dead(peers: &mut HashMap<String, Arc<Peer>>) -> Vec<Arc<Peer>> {
    let dead_keys: Vec<String> = peers
        .iter()
        .filter(|(_, peer)| peer.is_dead())
        .map(|(k, _)| k.clone())
        .collect();
    dead_keys
        .into_iter()
        .filter_map(|k| peers.remove(&k))
        .collect()
}

/// Edge rewrites non-publisher shared-chat viewer device IDs to `viewer_<16-hex-user-hash>_<suffix>`
/// without sending the assigned ID back to the viewer. Because publishers never initiate signaling
/// in shared-chat rooms, accept the viewer's chosen WebRTC role for rewritten viewer IDs while
/// preserving strict lexicographic tiebreak for symmetric org peers.
fn is_rewritten_shared_chat_viewer(device: &str) -> bool {
    let Some(rest) = device.strip_prefix("viewer_") else {
        return false;
    };
    let Some((hash, suffix)) = rest.split_once('_') else {
        return false;
    };
    hash.len() == 16
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && !suffix.is_empty()
}
struct Inner {
    device: String,
    connector: Arc<dyn Connector>,
    peers: Mutex<HashMap<String, Arc<Peer>>>,
    requested: Mutex<HashMap<String, tokio::time::Instant>>,
    output: mpsc::Sender<OutgoingSignal>,
    changed: Arc<Notify>,
    stop: CancellationToken,
    ice_servers: Vec<RTCIceServer>,
    udp_addrs: Vec<String>,
}
const PAIR_INTERVAL: Duration = Duration::from_secs(10);
const GATHER_BUDGET: Duration = Duration::from_secs(1);
#[derive(Clone)]
pub struct Peers(Arc<Inner>);
impl Peers {
    pub fn new(
        device: String,
        connector: Arc<dyn Connector>,
        stop: CancellationToken,
    ) -> (Self, mpsc::Receiver<OutgoingSignal>) {
        let (output, receiver) = mpsc::channel(64);
        (
            Self(Arc::new(Inner {
                device,
                connector,
                peers: Mutex::new(HashMap::new()),
                requested: Mutex::new(HashMap::new()),
                output,
                changed: Arc::new(Notify::new()),
                stop,
                ice_servers: vec![RTCIceServer {
                    urls: vec![
                        "stun:stun.l.google.com:19302".into(),
                        "stun:stun1.l.google.com:19302".into(),
                    ],
                    ..Default::default()
                }],
                udp_addrs: vec!["0.0.0.0:0".into()],
            })),
            receiver,
        )
    }
    pub fn set_ice_servers(&mut self, urls: Vec<String>) -> anyhow::Result<()> {
        let inner = Arc::get_mut(&mut self.0).context("preview peers already shared")?;
        inner.ice_servers = if urls.is_empty() {
            Vec::new()
        } else {
            vec![RTCIceServer {
                urls,
                ..Default::default()
            }]
        };
        Ok(())
    }
    pub fn set_udp_addrs(&mut self, addrs: Vec<String>) -> anyhow::Result<()> {
        let inner = Arc::get_mut(&mut self.0).context("preview peers already shared")?;
        inner.udp_addrs = addrs;
        Ok(())
    }
    async fn send(&self, to: &str, signal: Signal) -> anyhow::Result<()> {
        tokio::select! { _ = self.0.stop.cancelled() => anyhow::bail!("preview networking stopped"), result = self.0.output.send(OutgoingSignal { to: to.into(), signal }) => { result?; Ok(()) } }
    }
    async fn create(
        &self,
        device: &str,
        session: String,
        initiator: bool,
    ) -> anyhow::Result<Arc<Peer>> {
        tracing::debug!(initiator, "creating preview peer");
        let (ready, receiver) = watch::channel(None);
        let (gathered, gathering) = watch::channel(false);
        let stop = self.0.stop.child_token();
        let handler = Arc::new(Handler {
            ready,
            gathered,
            channel_claimed: AtomicBool::new(false),
            connector: Arc::new(PeerScoped::new(device, self.0.connector.clone())),
            initiator,
            stop: stop.clone(),
            changed: self.0.changed.clone(),
            inner: Arc::downgrade(&self.0),
            device: device.to_owned(),
            session: session.clone(),
        });
        let pc: Arc<dyn PeerConnection> = Arc::new(
            PeerConnectionBuilder::new()
                .with_runtime(crate::runtime::runtime())
                .with_setting_engine(setting_engine())
                .with_configuration(
                    RTCConfigurationBuilder::new()
                        .with_ice_servers(self.0.ice_servers.clone())
                        .build(),
                )
                .with_handler(handler.clone())
                .with_udp_addrs(self.0.udp_addrs.clone())
                .with_data_channel_send_buffer_limit(256 * 1024)
                .with_sctp_receive_buffer_size(512 * 1024)
                .build()
                .await?,
        );
        if initiator {
            let channel = pc.create_data_channel("zeron-preview-v1", None).await?;
            handler.attach(channel);
        }
        tracing::debug!(initiator, "created preview peer");
        Ok(Arc::new(Peer {
            session,
            initiator,
            pc,
            ready: receiver,
            gathered: gathering,
            stop,
        }))
    }
    async fn description(&self, peer: &Peer, offer: bool) -> anyhow::Result<RTCSessionDescription> {
        tracing::debug!(offer, "creating preview description");
        let description = if offer {
            peer.pc.create_offer(None).await?
        } else {
            peer.pc.create_answer(None).await?
        };
        peer.pc.set_local_description(description).await?;
        tracing::debug!(offer, "gathering preview candidates");
        let mut gathered = peer.gathered.clone();
        match tokio::time::timeout(GATHER_BUDGET, gathered.wait_for(|done| *done)).await {
            Ok(result) => {
                result.context("preview candidate gathering stopped")?;
            }
            Err(_) => {
                tracing::warn!("preview STUN discovery incomplete; trying available ICE candidates")
            }
        }
        let description = peer
            .pc
            .local_description()
            .await
            .context("missing local preview SDP")?;
        tracing::debug!(offer, "sending preview description");
        anyhow::ensure!(
            description.sdp.contains("a=candidate:"),
            "No local preview connection candidates are available"
        );
        Ok(description)
    }
    async fn remove_exact(&self, device: &str, peer: &Arc<Peer>) {
        let removed = {
            let mut peers = self.0.peers.lock().await;
            if peers.get(device).is_some_and(|p| Arc::ptr_eq(p, peer)) {
                peers.remove(device)
            } else {
                None
            }
        };
        if let Some(removed) = removed {
            removed.close().await;
        } else {
            peer.close().await;
        }
    }
    async fn offer(&self, device: &str, session: String, requested: bool) -> anyhow::Result<()> {
        let dead = {
            let mut peers = self.0.peers.lock().await;
            let dead = prune_dead(&mut peers);
            if let Some(existing) = peers.get(device) {
                if !existing.is_dead() && (!requested || existing.session == session) {
                    drop(peers);
                    for p in dead {
                        p.close().await;
                    }
                    return Ok(());
                }
            }
            if peers.len() >= 16 && !peers.contains_key(device) {
                drop(peers);
                for p in dead {
                    p.close().await;
                }
                anyhow::bail!("too many preview peers");
            }
            dead
        };
        for p in dead {
            p.close().await;
        }
        let peer = self.create(device, session.clone(), true).await?;
        let (old, dead_after, keep_existing, too_many) = {
            let mut peers = self.0.peers.lock().await;
            let dead_after = prune_dead(&mut peers);
            if self.0.stop.is_cancelled() {
                (None, dead_after, true, false)
            } else if let Some(existing) = peers.get(device)
                && !existing.is_dead()
                && (!requested || existing.session == session)
            {
                (None, dead_after, true, false)
            } else if peers.len() >= 16 && !peers.contains_key(device) {
                (None, dead_after, false, true)
            } else {
                (peers.insert(device.into(), peer.clone()), dead_after, false, false)
            }
        };
        for p in dead_after {
            p.close().await;
        }
        if keep_existing {
            peer.close().await;
            return Ok(());
        }
        if too_many {
            peer.close().await;
            anyhow::bail!("too many preview peers");
        }
        if let Some(old) = old {
            old.close().await;
        }
        let result = async {
            let sdp = self.description(&peer, true).await?;
            self.send(
                device,
                Signal {
                    kind: "offer".into(),
                    session: peer.session.clone(),
                    sdp: Some(sdp),
                },
            )
            .await
        }
        .await;
        if result.is_err() {
            self.remove_exact(device, &peer).await;
        }
        result
    }
    pub async fn signal(&self, device: &str, signal: Signal) -> anyhow::Result<()> {
        anyhow::ensure!(
            device != self.0.device && !signal.session.is_empty() && signal.session.len() <= 128,
            "invalid preview pairing"
        );
        let rewritten_viewer = is_rewritten_shared_chat_viewer(device);
        match signal.kind.as_str() {
            "connect" => {
                anyhow::ensure!(
                    (self.0.device.as_str() < device || rewritten_viewer) && signal.sdp.is_none(),
                    "invalid preview initiator"
                );
                self.offer(device, signal.session, true).await?;
            }
            "offer" => {
                anyhow::ensure!(
                    device < self.0.device.as_str() || rewritten_viewer,
                    "invalid preview offer sender"
                );
                let dead = {
                    let mut peers = self.0.peers.lock().await;
                    let dead = prune_dead(&mut peers);
                    if peers.len() >= 16 && !peers.contains_key(device) {
                        drop(peers);
                        for p in dead {
                            p.close().await;
                        }
                        anyhow::bail!("too many preview peers");
                    }
                    dead
                };
                for p in dead {
                    p.close().await;
                }
                let peer = self.create(device, signal.session, false).await?;
                let (old, dead_after, stopped, too_many) = {
                    let mut peers = self.0.peers.lock().await;
                    let dead_after = prune_dead(&mut peers);
                    if self.0.stop.is_cancelled() {
                        (None, dead_after, true, false)
                    } else if peers.len() >= 16 && !peers.contains_key(device) {
                        (None, dead_after, false, true)
                    } else {
                        (
                            peers.insert(device.into(), peer.clone()),
                            dead_after,
                            false,
                            false,
                        )
                    }
                };
                for p in dead_after {
                    p.close().await;
                }
                if stopped {
                    peer.close().await;
                    anyhow::bail!("preview networking stopped");
                }
                if too_many {
                    peer.close().await;
                    anyhow::bail!("too many preview peers");
                }
                if let Some(old) = old {
                    old.close().await;
                }
                let result = async {
                    let offer = signal.sdp.context("missing offer")?;
                    let their_public = public_addresses(&offer.sdp);
                    let (kept, held) = if their_public.is_empty() {
                        (offer.sdp, Vec::new())
                    } else {
                        split_lan_candidates(&offer.sdp)
                    };
                    peer.pc
                        .set_remote_description(RTCSessionDescription::offer(kept)?)
                        .await?;
                    let sdp = self.description(&peer, false).await?;
                    if lan_may_reach(&public_addresses(&sdp.sdp), &their_public) {
                        for candidate in held {
                            let candidate = RTCIceCandidateInit {
                                candidate: candidate.trim_start_matches("a=").to_owned(),
                                ..Default::default()
                            };
                            if let Err(error) = peer.pc.add_ice_candidate(candidate).await {
                                tracing::debug!(%error, "preview LAN candidate refused");
                            }
                        }
                    }
                    self.send(
                        device,
                        Signal {
                            kind: "answer".into(),
                            session: peer.session.clone(),
                            sdp: Some(sdp),
                        },
                    )
                    .await
                }
                .await;
                if result.is_err() {
                    self.remove_exact(device, &peer).await;
                }
                result?;
            }
            "answer" => {
                let peer = self
                    .0
                    .peers
                    .lock()
                    .await
                    .get(device)
                    .cloned()
                    .context("unexpected preview answer")?;
                anyhow::ensure!(
                    (self.0.device.as_str() < device || rewritten_viewer) && peer.initiator,
                    "invalid preview answer sender"
                );
                anyhow::ensure!(peer.session == signal.session, "stale preview answer");
                let mut answer = signal.sdp.context("missing answer")?;
                let ours = peer.pc.local_description().await.map(|sdp| sdp.sdp);
                if !lan_may_reach(
                    &public_addresses(ours.as_deref().unwrap_or_default()),
                    &public_addresses(&answer.sdp),
                ) {
                    answer = RTCSessionDescription::answer(split_lan_candidates(&answer.sdp).0)?;
                }
                peer.pc.set_remote_description(answer).await?;
            }
            _ => anyhow::bail!("unknown preview signaling message"),
        }
        self.0.changed.notify_waiters();
        Ok(())
    }
    pub async fn open(
        &self,
        device: &str,
        service: &str,
        websocket: bool,
    ) -> anyhow::Result<Stream> {
        self.connect(device).await?.open(service, websocket).await
    }
    pub async fn connect(&self, device: &str) -> anyhow::Result<Mux> {
        self.connect_with_timeout(device, Duration::from_secs(30))
            .await
    }
    async fn connect_with_timeout(&self, device: &str, budget: Duration) -> anyhow::Result<Mux> {
        let device = device.to_owned();
        let result = tokio::time::timeout(budget, async {
            let stale = {
                let mut peers = self.0.peers.lock().await;
                if peers.get(&device).is_some_and(|p| p.is_dead()) {
                    peers.remove(&device)
                } else {
                    None
                }
            };
            if let Some(peer) = stale {
                peer.close().await;
            }
            loop {
                let changed = self.0.changed.notified();
                if let Some(mux) = self.ready(&device).await {
                    return Ok(mux);
                }
                self.pair(&device).await?;
                tokio::select! {
                    _ = self.0.stop.cancelled() => anyhow::bail!("preview networking stopped"),
                    _ = changed => {},
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                }
            }
        })
        .await;
        if result.is_err() {
            // Never evict a concurrently established healthy peer if timeout raced with open.
            self.remove_if_unopened(&device).await;
        }
        result.context("Could not connect directly to this device. Check that both devices are online and their networks allow WebRTC.")?
    }
    async fn remove_if_unopened(&self, device: &str) {
        let unopened = {
            let mut peers = self.0.peers.lock().await;
            if peers.get(device).is_some_and(|peer| peer.is_open()) {
                return;
            }
            peers.remove(device)
        };
        self.0.requested.lock().await.remove(device);
        if let Some(peer) = unopened {
            peer.close().await;
        }
        self.0.changed.notify_waiters();
    }
    pub async fn ready(&self, device: &str) -> Option<Mux> {
        let mux = self
            .0
            .peers
            .lock()
            .await
            .get(device)
            .and_then(|peer| peer.ready.borrow().clone());
        mux.filter(|m| !m.is_closed())
    }
    async fn pair(&self, device: &str) -> anyhow::Result<()> {
        {
            let mut requested = self.0.requested.lock().await;
            let now = tokio::time::Instant::now();
            if requested
                .get(device)
                .is_some_and(|at| now.duration_since(*at) < PAIR_INTERVAL)
            {
                return Ok(());
            }
            requested.insert(device.to_owned(), now);
        }
        let session = uuid::Uuid::new_v4().to_string();
        if self.0.device.as_str() < device {
            self.offer(device, session, false).await
        } else {
            self.send(
                device,
                Signal {
                    kind: "connect".into(),
                    session,
                    sdp: None,
                },
            )
            .await
        }
    }
    pub async fn remove(&self, device: &str) {
        self.0.requested.lock().await.remove(device);
        let peer = self.0.peers.lock().await.remove(device);
        if let Some(peer) = peer {
            peer.close().await;
        }
        self.0.changed.notify_waiters();
    }
    pub async fn clear_unopened(&self) {
        self.0.requested.lock().await.clear();
        let unopened: Vec<_> = {
            let mut peers = self.0.peers.lock().await;
            let names: Vec<_> = peers
                .iter()
                .filter(|(_, peer)| !peer.is_open())
                .map(|(name, _)| name.clone())
                .collect();
            names.iter().filter_map(|name| peers.remove(name)).collect()
        };
        for peer in unopened {
            peer.close().await;
        }
        self.0.changed.notify_waiters();
    }
    pub async fn gone(&self, device: &str) {
        let unopened = {
            let mut peers = self.0.peers.lock().await;
            if peers.get(device).is_some_and(|peer| !peer.is_open()) {
                peers.remove(device)
            } else {
                None
            }
        };
        if let Some(peer) = unopened {
            peer.close().await;
        }
        self.0.changed.notify_waiters();
    }
    pub async fn clear(&self) {
        self.0.requested.lock().await.clear();
        let peers = std::mem::take(&mut *self.0.peers.lock().await);
        for (_, peer) in peers {
            peer.close().await;
        }
        self.0.changed.notify_waiters();
    }
}
fn public_addresses(sdp: &str) -> HashSet<IpAddr> {
    sdp.lines()
        .filter_map(candidate_address)
        .filter(|(_, kind)| *kind == "srflx")
        .map(|(address, _)| address)
        .collect()
}

fn candidate_address(line: &str) -> Option<(IpAddr, &str)> {
    let mut fields = line.strip_prefix("a=candidate:")?.split_ascii_whitespace();
    let address = fields.nth(4)?.parse().ok()?;
    let kind = fields.nth(2)?;
    Some((address, kind))
}

fn split_lan_candidates(sdp: &str) -> (String, Vec<String>) {
    let mut kept = String::with_capacity(sdp.len());
    let mut lan = Vec::new();
    for line in sdp.split_inclusive('\n') {
        let private = candidate_address(line.trim_end()).is_some_and(|(address, kind)| {
            kind == "host" && matches!(address, IpAddr::V4(v4) if v4.is_private())
        });
        if private {
            lan.push(line.trim_end().to_owned());
        } else {
            kept.push_str(line);
        }
    }
    (kept, lan)
}

fn lan_may_reach(ours: &HashSet<IpAddr>, theirs: &HashSet<IpAddr>) -> bool {
    ours.is_empty() || theirs.is_empty() || !ours.is_disjoint(theirs)
}

fn setting_engine() -> SettingEngine {
    let mut setting = SettingEngine::default();
    setting.set_ice_connection_attempts(Some(Duration::from_millis(50)), Some(20));
    setting.set_srflx_acceptance_min_wait(Some(Duration::from_millis(100)));
    setting.set_prflx_acceptance_min_wait(Some(Duration::from_millis(150)));
    setting
}

struct Handler {
    channel_claimed: AtomicBool,
    ready: watch::Sender<Option<Mux>>,
    gathered: watch::Sender<bool>,
    connector: Arc<dyn Connector>,
    initiator: bool,
    stop: CancellationToken,
    changed: Arc<Notify>,
    inner: Weak<Inner>,
    device: String,
    session: String,
}
impl Handler {
    fn evict(&self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let device = self.device.clone();
        let session = self.session.clone();
        tokio::spawn(async move {
            let evicted = {
                let mut peers = inner.peers.lock().await;
                if peers
                    .get(&device)
                    .is_some_and(|p| p.session == session || p.is_dead())
                {
                    peers.remove(&device)
                } else {
                    None
                }
            };
            if let Some(peer) = evicted {
                peer.close().await;
            }
            inner.changed.notify_waiters();
        });
    }
    fn attach(&self, channel: Arc<dyn DataChannel>) {
        if self.channel_claimed.swap(true, Ordering::SeqCst) {
            tokio::spawn(async move {
                let _ = channel.close().await;
            });
            return;
        }
        let ready = self.ready.clone();
        let connector = self.connector.clone();
        let stop = self.stop.clone();
        let initiator = self.initiator;
        let changed = self.changed.clone();
        let inner = self.inner.clone();
        let device = self.device.clone();
        let session = self.session.clone();
        tokio::spawn(async move {
            let valid = channel.label().await.is_ok_and(|s| s == "zeron-preview-v1")
                && channel.ordered().await.unwrap_or(false)
                && channel.max_retransmits().await.is_ok_and(|v| v.is_none())
                && channel
                    .max_packet_life_time()
                    .await
                    .is_ok_and(|v| v.is_none());
            if !valid {
                let _ = channel.close().await;
                return;
            }
            loop {
                let event = tokio::select! { _ = stop.cancelled() => return, event = channel.poll() => event };
                match event {
                    Some(DataChannelEvent::OnOpen) => {
                        if ready.borrow().is_some() {
                            let _ = channel.close().await;
                            return;
                        }
                        let mux = Mux::start(
                            Arc::new(ChannelTransport(channel)),
                            connector,
                            initiator,
                            stop.child_token(),
                        );
                        let closed_mux = mux.clone();
                        ready.send_replace(Some(mux));
                        changed.notify_waiters();
                        tokio::spawn(async move {
                            closed_mux.closed().await;
                            stop.cancel();
                            ready.send_replace(None);
                            if let Some(inner) = inner.upgrade() {
                                let evicted = {
                                    let mut peers = inner.peers.lock().await;
                                    if peers
                                        .get(&device)
                                        .is_some_and(|p| p.session == session || p.is_dead())
                                    {
                                        peers.remove(&device)
                                    } else {
                                        None
                                    }
                                };
                                if let Some(peer) = evicted {
                                    peer.close().await;
                                }
                                inner.changed.notify_waiters();
                            }
                        });
                        return;
                    }
                    None | Some(DataChannelEvent::OnClose) => return,
                    _ => {}
                }
            }
        });
    }
}
#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.gathered.send_replace(true);
        }
    }
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        if event.candidate.typ == RTCIceCandidateType::Srflx {
            self.gathered.send_replace(true);
        }
    }
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        if matches!(
            state,
            RTCPeerConnectionState::Failed
                | RTCPeerConnectionState::Closed
                | RTCPeerConnectionState::Disconnected
        ) {
            self.stop.cancel();
            self.ready.send_replace(None);
            self.changed.notify_waiters();
            self.evict();
        }
    }
    async fn on_data_channel(&self, channel: Arc<dyn DataChannel>) {
        self.attach(channel);
    }
}
struct ChannelTransport(Arc<dyn DataChannel>);
#[async_trait::async_trait]
impl Transport for ChannelTransport {
    async fn send(&self, bytes: &[u8]) -> anyhow::Result<()> {
        self.0.send(bytes::BytesMut::from(bytes)).await?;
        Ok(())
    }
    async fn receive(&self) -> anyhow::Result<Vec<u8>> {
        loop {
            match self.0.poll().await {
                Some(DataChannelEvent::OnMessage(message)) => {
                    anyhow::ensure!(
                        message.data.len() <= 8197,
                        "oversized preview DataChannel frame"
                    );
                    return Ok(message.data.to_vec());
                }
                None | Some(DataChannelEvent::OnClose) => {
                    anyhow::bail!("preview DataChannel closed")
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const OFFICE: &str = "v=0\r\n\
        a=candidate:1 1 udp 2130706431 192.168.1.202 57396 typ host\r\n\
        a=candidate:2 1 udp 2130706431 100.95.236.38 54551 typ host\r\n\
        a=candidate:3 1 udp 1694498815 154.20.139.229 2358 typ srflx raddr 0.0.0.0 rport 57396\r\n\
        a=end-of-candidates\r\n";

    fn addresses(list: &[&str]) -> HashSet<IpAddr> {
        list.iter().map(|ip| ip.parse().unwrap()).collect()
    }

    #[test]
    fn a_description_says_where_its_device_is() {
        assert_eq!(public_addresses(OFFICE), addresses(&["154.20.139.229"]));
        assert!(public_addresses("v=0\r\na=candidate:1 1 udp 1 10.0.0.2 5 typ host\r\n").is_empty());
    }

    #[test]
    fn only_private_lan_addresses_are_split_off() {
        let (kept, lan) = split_lan_candidates(OFFICE);
        assert_eq!(lan, ["a=candidate:1 1 udp 2130706431 192.168.1.202 57396 typ host"]);
        assert!(!kept.contains("192.168.1.202"));
        assert!(kept.contains("100.95.236.38"), "a tailnet is routed");
        assert!(kept.contains("154.20.139.229"));
        assert!(kept.contains("a=end-of-candidates"));
        assert!(kept.starts_with("v=0\r\n"));
    }

    #[test]
    fn lan_addresses_count_only_for_a_possible_neighbour() {
        let home = addresses(&["108.180.45.253"]);
        let office = addresses(&["154.20.139.229"]);
        assert!(!lan_may_reach(&home, &office), "two networks");
        assert!(lan_may_reach(&home, &home), "behind the same NAT");
        assert!(lan_may_reach(&HashSet::new(), &office), "STUN is blocked here");
        assert!(lan_may_reach(&home, &HashSet::new()), "STUN is blocked there");
    }
    struct Echo;
    #[async_trait::async_trait]
    impl Connector for Echo {
        async fn connect(&self, id: &str) -> anyhow::Result<crate::mux::BoxIo> {
            anyhow::ensure!(id == "service", "unknown service");
            let (client, server) = tokio::io::duplex(65536);
            tokio::spawn(async move {
                let (mut r, mut w) = tokio::io::split(server);
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
            Ok(Box::new(client))
        }
    }
    #[tokio::test]
    async fn unreachable_stun_does_not_block_usable_peer_candidates() {
        let blackhole = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let stop = CancellationToken::new();
        let (mut a, mut a_out) = Peers::new("a".into(), Arc::new(Echo), stop.clone());
        let (mut b, mut b_out) = Peers::new("b".into(), Arc::new(Echo), stop.clone());
        a.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        b.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        let servers = vec![RTCIceServer {
            urls: vec![format!("stun:{}", blackhole.local_addr().unwrap())],
            ..Default::default()
        }];
        Arc::get_mut(&mut a.0).unwrap().ice_servers = servers.clone();
        Arc::get_mut(&mut b.0).unwrap().ice_servers = servers;
        let peer_b = b.clone();
        let forward_a = tokio::spawn(async move {
            while let Some(message) = a_out.recv().await {
                peer_b.signal("a", message.signal).await.unwrap();
            }
        });
        let peer_a = a.clone();
        let forward_b = tokio::spawn(async move {
            while let Some(message) = b_out.recv().await {
                peer_a.signal("b", message.signal).await.unwrap();
            }
        });
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            let mut stream = b.open("a", "service", false).await.unwrap();
            stream
                .write_all(b"preview through available candidates")
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, b"preview through available candidates");
        })
        .await;
        stop.cancel();
        a.clear().await;
        b.clear().await;
        forward_a.abort();
        forward_b.abort();
        result.expect("a failed STUN probe must not prevent peer setup");
    }
    fn loopback_pair(stop: &CancellationToken) -> (Peers, Peers, [tokio::task::JoinHandle<()>; 2]) {
        let (mut a, mut a_out) = Peers::new("a".into(), Arc::new(Echo), stop.clone());
        let (mut b, mut b_out) = Peers::new("b".into(), Arc::new(Echo), stop.clone());
        a.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        b.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        a.set_ice_servers(Vec::new()).unwrap();
        b.set_ice_servers(Vec::new()).unwrap();
        let peer_b = b.clone();
        let forward_a = tokio::spawn(async move {
            while let Some(message) = a_out.recv().await {
                let _ = peer_b.signal("a", message.signal).await;
            }
        });
        let peer_a = a.clone();
        let forward_b = tokio::spawn(async move {
            while let Some(message) = b_out.recv().await {
                let _ = peer_a.signal("b", message.signal).await;
            }
        });
        (a, b, [forward_a, forward_b])
    }
    #[tokio::test]
    async fn an_open_connection_outlives_signaling_going_away() {
        let stop = CancellationToken::new();
        let (a, b, forwards) = loopback_pair(&stop);
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            echo_round(&b, "a").await;
            let before = a.ready("b").await.expect("connected");
            a.clear_unopened().await;
            b.gone("a").await;
            assert!(!before.is_closed(), "the same connection, not a new pairing");
            assert!(a.ready("b").await.is_some());
            echo_round(&b, "a").await;
            echo_round(&a, "b").await;
        })
        .await;
        stop.cancel();
        a.clear().await;
        b.clear().await;
        forwards.iter().for_each(|forward| forward.abort());
        result.expect("stalled");
    }
    #[tokio::test]
    async fn a_device_that_left_is_not_offered_to_again_at_once() {
        let stop = CancellationToken::new();
        let (mut a, mut out) = Peers::new("a".into(), Arc::new(Echo), stop.clone());
        a.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        a.set_ice_servers(Vec::new()).unwrap();
        a.pair("b").await.unwrap();
        assert_eq!(out.recv().await.expect("an offer").signal.kind, "offer");
        a.gone("b").await;
        assert!(a.0.peers.lock().await.is_empty(), "a half-made peer has no one to answer it");
        a.pair("b").await.unwrap();
        assert!(out.try_recv().is_err(), "paced, not repeated");
        stop.cancel();
        a.clear().await;
    }
    async fn echo_round(peers: &Peers, device: &str) {
        let mut stream = peers.open(device, "service", false).await.unwrap();
        stream.write_all(b"ping").await.unwrap();
        stream.shutdown().await.unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(bytes, b"ping");
    }
    #[tokio::test]
    async fn a_dropped_peer_pairs_again_without_waiting_for_ice_failure() {
        let stop = CancellationToken::new();
        let (mut a, mut a_out) = Peers::new("a".into(), Arc::new(Echo), stop.clone());
        let (mut b, mut b_out) = Peers::new("b".into(), Arc::new(Echo), stop.clone());
        a.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        b.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        a.set_ice_servers(Vec::new()).unwrap();
        b.set_ice_servers(Vec::new()).unwrap();
        let peer_b = b.clone();
        let forward_a = tokio::spawn(async move {
            while let Some(message) = a_out.recv().await {
                let _ = peer_b.signal("a", message.signal).await;
            }
        });
        let peer_a = a.clone();
        let forward_b = tokio::spawn(async move {
            while let Some(message) = b_out.recv().await {
                let _ = peer_a.signal("b", message.signal).await;
            }
        });
        let result = tokio::time::timeout(Duration::from_secs(40), async {
            echo_round(&b, "a").await;
            b.remove("a").await;
            tokio::time::timeout(Duration::from_secs(8), echo_round(&b, "a"))
                .await
                .expect("re-pair after the requester dropped its peer stalled");
            a.remove("b").await;
            tokio::time::timeout(Duration::from_secs(8), echo_round(&a, "b"))
                .await
                .expect("re-pair after the initiator dropped its peer stalled");
            echo_round(&b, "a").await;
        })
        .await;
        stop.cancel();
        a.clear().await;
        b.clear().await;
        forward_a.abort();
        forward_b.abort();
        result.expect("re-pairing test stalled");
    }
    #[tokio::test]
    async fn actual_webrtc_pair_streams_in_both_directions() {
        let stop = CancellationToken::new();
        let (mut a, mut a_out) = Peers::new("a".into(), Arc::new(Echo), stop.clone());
        let (mut b, mut b_out) = Peers::new("b".into(), Arc::new(Echo), stop.clone());
        a.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        b.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        Arc::get_mut(&mut a.0).unwrap().ice_servers.clear();
        Arc::get_mut(&mut b.0).unwrap().ice_servers.clear();
        let peer_b = b.clone();
        let forward_a = tokio::spawn(async move {
            while let Some(message) = a_out.recv().await {
                peer_b.signal("a", message.signal).await.unwrap();
            }
        });
        let peer_a = a.clone();
        let forward_b = tokio::spawn(async move {
            while let Some(message) = b_out.recv().await {
                peer_a.signal("b", message.signal).await.unwrap();
            }
        });
        futures::future::join_all((0..8).map(|_| async {
            let mut stream = b.open("a", "service", false).await.unwrap();
            stream.write_all(b"asset").await.unwrap();
            stream.shutdown().await.unwrap();
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, b"asset");
        }))
        .await;
        for (from, to) in [(&b, "a"), (&a, "b")] {
            let stream = from.open(to, "service", true).await.unwrap();
            let (mut read, mut write) = tokio::io::split(stream);
            let expected = vec![42; 1024 * 1024 + 3];
            let bytes = expected.clone();
            tokio::time::timeout(Duration::from_secs(15), async {
                let sender = async {
                    write.write_all(&bytes).await.unwrap();
                    write.shutdown().await.unwrap();
                };
                let receiver = async {
                    let mut received = Vec::new();
                    read.read_to_end(&mut received).await.unwrap();
                    assert_eq!(received.len(), expected.len());
                    assert!(received == expected);
                };
                tokio::join!(sender, receiver);
            })
            .await
            .expect("P2P stream stalled");
        }
        stop.cancel();
        a.clear().await;
        b.clear().await;
        forward_a.abort();
        forward_b.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "benchmark"]
    async fn bench_cross_process_round_trip() {
        use tokio::io::AsyncBufReadExt;
        let stop = CancellationToken::new();
        let child_role = std::env::var("BENCH_CHILD").is_ok();
        let me = if child_role { "a" } else { "b" };
        let (mut peers, mut out) = Peers::new(me.into(), Arc::new(Echo), stop.clone());
        peers.set_ice_servers(Vec::new()).unwrap();
        let udp = std::env::var("BENCH_UDP").unwrap_or_else(|_| "127.0.0.1:0".into());
        peers.set_udp_addrs(vec![udp]).unwrap();
        if child_role {
            let p = peers.clone();
            tokio::spawn(async move {
                let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(json) = line.strip_prefix("SIG ") {
                        let _ = p.signal("b", serde_json::from_str(json).unwrap()).await;
                    }
                }
                std::process::exit(0);
            });
            while let Some(m) = out.recv().await {
                println!("SIG {}", serde_json::to_string(&m.signal).unwrap());
            }
            return;
        }
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "peer::tests::bench_cross_process_round_trip",
                "--nocapture",
            ])
            .env("BENCH_CHILD", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        tokio::spawn(async move {
            while let Some(m) = out.recv().await {
                let line = format!("SIG {}\n", serde_json::to_string(&m.signal).unwrap());
                stdin.write_all(line.as_bytes()).await.unwrap();
            }
        });
        let p = peers.clone();
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(json) = line.strip_prefix("SIG ") {
                    let _ = p.signal("a", serde_json::from_str(json).unwrap()).await;
                }
            }
        });
        let mut stream = peers.open("a", "service", false).await.unwrap();
        let mut byte = [0u8; 1];
        for gap in [0u64, 120] {
            let mut times = Vec::new();
            for _ in 0..60 {
                tokio::time::sleep(Duration::from_millis(gap)).await;
                let t = std::time::Instant::now();
                stream.write_all(b"x").await.unwrap();
                stream.read_exact(&mut byte).await.unwrap();
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            eprintln!(
                "XRTT gap={gap}ms p50={:.2} p90={:.2} min={:.2} max={:.2}",
                times[30], times[54], times[0], times[59]
            );
        }
        stop.cancel();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "benchmark"]
    async fn bench_small_frame_round_trip() {
        let stop = CancellationToken::new();
        let (mut a, mut a_out) = Peers::new("a".into(), Arc::new(Echo), stop.clone());
        let (mut b, mut b_out) = Peers::new("b".into(), Arc::new(Echo), stop.clone());
        a.set_ice_servers(Vec::new()).unwrap();
        b.set_ice_servers(Vec::new()).unwrap();
        a.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        b.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        let peer_b = b.clone();
        tokio::spawn(async move {
            while let Some(m) = a_out.recv().await {
                let _ = peer_b.signal("a", m.signal).await;
            }
        });
        let peer_a = a.clone();
        tokio::spawn(async move {
            while let Some(m) = b_out.recv().await {
                let _ = peer_a.signal("b", m.signal).await;
            }
        });
        let paired = std::time::Instant::now();
        let mut stream = b.open("a", "service", false).await.unwrap();
        eprintln!("PAIR+OPEN {:?}", paired.elapsed());
        let mut byte = [0u8; 1];
        for gap in [0u64, 120] {
            let mut times = Vec::new();
            for _ in 0..60 {
                tokio::time::sleep(Duration::from_millis(gap)).await;
                let t = std::time::Instant::now();
                stream.write_all(b"x").await.unwrap();
                stream.read_exact(&mut byte).await.unwrap();
                times.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            eprintln!(
                "RTT gap={gap}ms p50={:.2} p90={:.2} min={:.2} max={:.2}",
                times[30], times[54], times[0], times[59]
            );
        }
        stop.cancel();
    }

    #[test]
    fn rewritten_shared_chat_viewer_id_pattern_matches_edge_format_strictly() {
        assert!(is_rewritten_shared_chat_viewer(
            "viewer_0123456789abcdef_laptop"
        ));
        assert!(is_rewritten_shared_chat_viewer(
            "viewer_deadbeefcafe0001_a_b_c"
        ));
        assert!(!is_rewritten_shared_chat_viewer("viewer_short_laptop"));
        assert!(!is_rewritten_shared_chat_viewer(
            "viewer_0123456789ABCDEF_laptop"
        ));
        assert!(!is_rewritten_shared_chat_viewer(
            "viewer_0123456789abcdef_"
        ));
        assert!(!is_rewritten_shared_chat_viewer("host-a"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shared_chat_rewritten_viewer_id_pairs_in_both_offer_and_connect_directions() {
        // Case 1: viewer local ID ("a-viewer") < host ("b-host"), so viewer sends "offer",
        // but Edge rewrites viewer -> "viewer_0123456789abcdef_a-viewer" which is > "b-host"!
        // Case 2: viewer local ID ("z-viewer") > host ("w-host"), so viewer sends "connect",
        // but Edge rewrites viewer -> "viewer_0123456789abcdef_z-viewer" which is < "w-host"!
        for (viewer_local, host_id, viewer_wire) in [
            ("a-viewer", "b-host", "viewer_0123456789abcdef_a-viewer"),
            ("z-viewer", "w-host", "viewer_0123456789abcdef_z-viewer"),
        ] {
            let stop = CancellationToken::new();
            let (mut host, mut host_out) =
                Peers::new(host_id.into(), Arc::new(Echo), stop.clone());
            let (mut viewer, mut viewer_out) =
                Peers::new(viewer_local.into(), Arc::new(Echo), stop.clone());
            host.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
            viewer.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
            host.set_ice_servers(Vec::new()).unwrap();
            viewer.set_ice_servers(Vec::new()).unwrap();

            let host_for_v = host.clone();
            let wire = viewer_wire.to_owned();
            let fwd_v = tokio::spawn(async move {
                while let Some(msg) = viewer_out.recv().await {
                    host_for_v.signal(&wire, msg.signal).await.unwrap();
                }
            });
            let viewer_for_h = viewer.clone();
            let h_id = host_id.to_owned();
            let fwd_h = tokio::spawn(async move {
                while let Some(msg) = host_out.recv().await {
                    viewer_for_h.signal(&h_id, msg.signal).await.unwrap();
                }
            });

            tokio::time::timeout(Duration::from_secs(15), echo_round(&viewer, host_id))
                .await
                .unwrap_or_else(|_| {
                    panic!("shared-chat pairing stalled for {viewer_local} -> {host_id}")
                });

            stop.cancel();
            host.clear().await;
            viewer.clear().await;
            fwd_v.abort();
            fwd_h.abort();
        }
    }

    #[tokio::test]
    async fn org_peers_still_enforce_strict_lexicographic_tiebreak() {
        let stop = CancellationToken::new();
        let (a, _a_out) = Peers::new("a-org".into(), Arc::new(Echo), stop.clone());
        let (b, _b_out) = Peers::new("b-org".into(), Arc::new(Echo), stop.clone());

        // "a-org" < "b-org", so "a-org" is initiator; "b-org" cannot send "offer" to "a-org".
        assert!(
            a.signal(
                "b-org",
                Signal {
                    kind: "offer".into(),
                    session: "s1".into(),
                    sdp: None,
                },
            )
            .await
            .is_err()
        );
        // "a-org" cannot send "connect" to "b-org" because "b-org" > "a-org".
        assert!(
            b.signal(
                "a-org",
                Signal {
                    kind: "connect".into(),
                    session: "s1".into(),
                    sdp: None,
                },
            )
            .await
            .is_err()
        );
        stop.cancel();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dead_peers_are_evicted_and_do_not_exhaust_16_slots() {
        let stop = CancellationToken::new();
        let (mut a, mut a_out) = Peers::new("a".into(), Arc::new(Echo), stop.clone());
        let (mut b, mut b_out) = Peers::new("b".into(), Arc::new(Echo), stop.clone());
        a.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        b.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        a.set_ice_servers(Vec::new()).unwrap();
        b.set_ice_servers(Vec::new()).unwrap();

        // Create 16 peers on `a`, then cancel their tokens to simulate failed/closed/disconnected peers.
        for i in 0..16 {
            let dev = format!("peer-{i:02}");
            a.offer(&dev, format!("sess-{i}"), false).await.unwrap();
            let _ = a_out.try_recv();
        }
        assert_eq!(a.0.peers.lock().await.len(), 16);
        {
            let peers = a.0.peers.lock().await;
            for peer in peers.values() {
                peer.stop.cancel();
            }
        }

        // Now pair with a 17th device `"b"` — dead peers must be pruned so pairing succeeds!
        let peer_b = b.clone();
        let f1 = tokio::spawn(async move {
            while let Some(msg) = a_out.recv().await {
                if msg.to == "b" {
                    let _ = peer_b.signal("a", msg.signal).await;
                }
            }
        });
        let peer_a = a.clone();
        let f2 = tokio::spawn(async move {
            while let Some(msg) = b_out.recv().await {
                let _ = peer_a.signal("b", msg.signal).await;
            }
        });

        tokio::time::timeout(Duration::from_secs(15), echo_round(&b, "a"))
            .await
            .expect("17th peer must connect after dead peers are evicted");
        assert_eq!(a.0.peers.lock().await.len(), 1);

        stop.cancel();
        a.clear().await;
        b.clear().await;
        f1.abort();
        f2.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_timeout_does_not_evict_concurrently_established_healthy_peer() {
        let stop = CancellationToken::new();
        let (a, b, forwards) = loopback_pair(&stop);
        tokio::time::timeout(Duration::from_secs(15), echo_round(&b, "a"))
            .await
            .unwrap();
        let live_mux = b.ready("a").await.expect("peer is healthy and open");

        // Even if a concurrent connect() hits timeout and runs cleanup, healthy open peer survives!
        b.remove_if_unopened("a").await;
        assert!(
            !live_mux.is_closed(),
            "healthy open peer must not be closed by connect timeout cleanup"
        );
        assert!(b.ready("a").await.is_some());

        // Zero-duration timeout on an already-open peer also never evicts it!
        let _ = b.connect_with_timeout("a", Duration::ZERO).await;
        assert!(!live_mux.is_closed());
        assert!(b.ready("a").await.is_some());
        echo_round(&b, "a").await;

        stop.cancel();
        a.clear().await;
        b.clear().await;
        forwards.iter().for_each(|h| h.abort());
    }
}
