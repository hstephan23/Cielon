use crate::{
    catalog::Catalog,
    peer::{OutgoingSignal, Peers, Signal},
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Notify, mpsc, watch};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use tokio_util::sync::CancellationToken;
use cielon_proto::PreviewService;
#[async_trait::async_trait]
pub trait TokenSource: Send + Sync {
    async fn token(&self) -> anyhow::Result<String>;
}
#[derive(Clone)]
pub struct Config {
    pub edge_url: String,
    pub org_id: String,
    pub tokens: Arc<dyn TokenSource>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RoomTarget {
    #[default]
    Org,
    SharedChat {
        chat_id: String,
        publisher: bool,
    },
}
impl RoomTarget {
    pub fn chat_id(&self) -> Option<&str> {
        match self {
            Self::Org => None,
            Self::SharedChat { chat_id, .. } => Some(chat_id.as_str()),
        }
    }
    fn publishes_catalog(&self) -> bool {
        matches!(self, Self::Org | Self::SharedChat { publisher: true, .. })
    }
    fn is_shared_chat(&self) -> bool {
        matches!(self, Self::SharedChat { .. })
    }
}
impl Config {
    pub fn coordinator_url_for(
        &self,
        room: &RoomTarget,
        device: &str,
        signing_in: bool,
    ) -> anyhow::Result<reqwest::Url> {
        coordinator_url(self, room, device, signing_in)
    }
}
pub type PeerSighting = Arc<dyn Fn(&str, Option<&str>) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SightingAction {
    Allow,
    /// Revoke any existing non-org peer connection for this device before promoting it to Org.
    ResetThenAllow,
    Reject,
}

pub(crate) trait RoomPeers: Send + Sync {
    fn on_catalog(&self, device: &str, room: &RoomTarget) -> SightingAction;
    fn on_signal(&self, device: &str, room: &RoomTarget) -> SightingAction;
    fn promote_org(&self, device: &str) -> bool;
    fn allows_signal(&self, device: &str, room: &RoomTarget) -> bool {
        let _ = (device, room);
        true
    }
    fn on_gone(&self, device: &str, room: &RoomTarget) -> bool;
    fn on_room_closed(&self, room: &RoomTarget) -> Vec<String>;
}

#[derive(Debug)]
struct AccessRevoked;
impl std::fmt::Display for AccessRevoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("preview access revoked")
    }
}
impl std::error::Error for AccessRevoked {}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Incoming {
    Catalog {
        device: String,
        services: Vec<PreviewService>,
    },
    Gone {
        device: String,
    },
    Signal {
        from: String,
        signal: Signal,
    },
}
pub async fn run(
    config: Config,
    catalog: Catalog,
    peers: Peers,
    outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
) {
    run_with_wake(
        config,
        catalog,
        peers,
        outgoing,
        stop,
        Arc::new(Notify::new()),
    )
    .await
}

pub async fn run_with_wake(
    config: Config,
    catalog: Catalog,
    peers: Peers,
    outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
    wake: Arc<Notify>,
) {
    run_signing_in(
        config,
        catalog,
        peers,
        outgoing,
        stop,
        wake,
        Arc::new(|| false),
    )
    .await
}

pub async fn run_unless_resting(
    config: Config,
    catalog: Catalog,
    peers: Peers,
    outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
    wake: Arc<Notify>,
    resting: watch::Receiver<bool>,
) {
    run_signing_in_unless_resting(
        config,
        catalog,
        peers,
        outgoing,
        stop,
        wake,
        Arc::new(|| false),
        resting,
    )
    .await
}

pub type SigningIn = Arc<dyn Fn() -> bool + Send + Sync>;

pub async fn run_signing_in(
    config: Config,
    catalog: Catalog,
    peers: Peers,
    outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
    wake: Arc<Notify>,
    signing_in: SigningIn,
) {
    let (_awake, resting) = watch::channel(false);
    run_signing_in_unless_resting(config, catalog, peers, outgoing, stop, wake, signing_in, resting).await
}

pub async fn run_room(
    config: Config,
    room: RoomTarget,
    catalog: Catalog,
    peers: Peers,
    outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
    wake: Arc<Notify>,
    signing_in: SigningIn,
    peer_sighting: Option<PeerSighting>,
) {
    let (_awake, resting) = watch::channel(false);
    run_room_unless_resting(
        config,
        room,
        catalog,
        peers,
        outgoing,
        stop,
        wake,
        signing_in,
        resting,
        peer_sighting,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_room_tracked(
    config: Config,
    room: RoomTarget,
    catalog: Catalog,
    peers: Peers,
    outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
    wake: Arc<Notify>,
    signing_in: SigningIn,
    room_peers: Arc<dyn RoomPeers>,
) {
    let (_awake, resting) = watch::channel(false);
    run_room_unless_resting(
        config,
        room,
        catalog,
        peers,
        outgoing,
        stop,
        wake,
        signing_in,
        resting,
        None,
        Some(room_peers),
    )
    .await
}

async fn resting_is(resting: &mut watch::Receiver<bool>, state: bool) -> bool {
    resting.wait_for(|rest| *rest == state).await.is_ok()
}

#[allow(clippy::too_many_arguments)]
async fn run_signing_in_unless_resting(
    config: Config,
    catalog: Catalog,
    peers: Peers,
    outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
    wake: Arc<Notify>,
    signing_in: SigningIn,
    resting: watch::Receiver<bool>,
) {
    run_room_unless_resting(
        config,
        RoomTarget::Org,
        catalog,
        peers,
        outgoing,
        stop,
        wake,
        signing_in,
        resting,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_room_unless_resting(
    config: Config,
    room: RoomTarget,
    catalog: Catalog,
    peers: Peers,
    mut outgoing: mpsc::Receiver<OutgoingSignal>,
    stop: CancellationToken,
    wake: Arc<Notify>,
    signing_in: SigningIn,
    mut resting: watch::Receiver<bool>,
    peer_sighting: Option<PeerSighting>,
    room_peers: Option<Arc<dyn RoomPeers>>,
) {
    let mut seen_in_room = std::collections::HashSet::<String>::new();
    loop {
        if *resting.borrow() {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = resting_is(&mut resting, false) => {}
            }
            continue;
        }
        let refused = {
            let connected = connect(
                &config,
                &room,
                &catalog,
                &peers,
                &mut outgoing,
                &wake,
                signing_in(),
                peer_sighting.as_ref(),
                room_peers.as_ref(),
                &mut seen_in_room,
            );
            let mut rest = resting.clone();
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = resting_is(&mut rest, true) => false,
                result = connected => {
                    let refused = result.as_ref().is_err_and(credentials_refused);
                    if let Err(error) = result { tracing::debug!(%error, chat_id = ?room.chat_id(), "preview coordinator disconnected"); }
                    refused
                }
            }
        };
        match &room {
            RoomTarget::Org => {
                catalog.clear_org_remote();
                if *resting.borrow() {
                    if let Some(tracker) = room_peers.as_deref() {
                        let _ = tracker.on_room_closed(&room);
                    }
                    peers.clear().await;
                } else if refused || config.tokens.token().await.is_err() {
                    if let Some(tracker) = room_peers.as_deref() {
                        for device in tracker.on_room_closed(&room) {
                            peers.remove(&device).await;
                        }
                        peers.clear_unopened().await;
                    } else {
                        peers.clear().await;
                    }
                } else {
                    peers.clear_unopened().await;
                }
            }
            RoomTarget::SharedChat { chat_id, .. } => {
                catalog.clear_shared_remote(chat_id);
                if let Some(tracker) = room_peers.as_deref() {
                    for device in tracker.on_room_closed(&room) {
                        peers.remove(&device).await;
                    }
                } else {
                    for device in seen_in_room.drain() {
                        if !catalog.has_remote_device(&device) {
                            peers.remove(&device).await;
                        }
                    }
                }
                if *resting.borrow() {
                    peers.clear().await;
                } else {
                    peers.clear_unopened().await;
                }
            }
        }
        seen_in_room.clear();
        while outgoing.try_recv().is_ok() {}
        let retry_delay = if refused && room.is_shared_chat() {
            Duration::from_secs(30)
        } else {
            Duration::from_secs(3)
        };
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = tokio::time::sleep(retry_delay) => {}
            _ = wake.notified() => {}
            _ = resting_is(&mut resting, true) => {}
        }
    }
    match &room {
        RoomTarget::Org => {
            catalog.clear_org_remote();
            if let Some(tracker) = room_peers.as_deref() {
                for device in tracker.on_room_closed(&room) {
                    peers.remove(&device).await;
                }
                peers.clear_unopened().await;
            } else {
                peers.clear().await;
            }
        }
        RoomTarget::SharedChat { chat_id, .. } => {
            catalog.clear_shared_remote(chat_id);
            if let Some(tracker) = room_peers.as_deref() {
                for device in tracker.on_room_closed(&room) {
                    peers.remove(&device).await;
                }
            } else {
                for device in seen_in_room.drain() {
                    if !catalog.has_remote_device(&device) {
                        peers.remove(&device).await;
                    }
                }
            }
        }
    }
}

fn credentials_refused(error: &anyhow::Error) -> bool {
    if error.downcast_ref::<AccessRevoked>().is_some() {
        return true;
    }
    matches!(
        error.downcast_ref::<tokio_tungstenite::tungstenite::Error>(),
        Some(tokio_tungstenite::tungstenite::Error::Http(response))
            if matches!(response.status().as_u16(), 401 | 403)
    )
}

fn coordinator_url(
    config: &Config,
    room: &RoomTarget,
    device: &str,
    signing_in: bool,
) -> anyhow::Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(&config.edge_url)?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|_| anyhow::anyhow!("invalid preview coordinator URL"))?;
    match room {
        RoomTarget::Org => url.set_path(&format!("/preview/{}/ws", config.org_id)),
        RoomTarget::SharedChat { chat_id, .. } => {
            url.set_path(&format!("/preview/chat/{chat_id}/ws"));
        }
    }
    let mut query = url.query_pairs_mut();
    query.clear().append_pair("device", device);
    if matches!(room, RoomTarget::SharedChat { publisher: true, .. }) {
        query.append_pair("role", "publisher");
    }
    if signing_in {
        query.append_pair("signIn", "1");
    }
    drop(query);
    Ok(url)
}

fn local_services_for_room(catalog: &Catalog, room: &RoomTarget) -> Vec<PreviewService> {
    let mut services = catalog.local_services();
    if let RoomTarget::SharedChat { chat_id, .. } = room {
        services.retain(|s| s.chat_id.as_deref() == Some(chat_id.as_str()));
    }
    services
}

const WAKE_PROBE: Duration = Duration::from_millis(2500);
#[allow(clippy::too_many_arguments)]
async fn connect(
    config: &Config,
    room: &RoomTarget,
    catalog: &Catalog,
    peers: &Peers,
    outgoing: &mut mpsc::Receiver<OutgoingSignal>,
    wake: &Notify,
    signing_in: bool,
    peer_sighting: Option<&PeerSighting>,
    room_peers: Option<&Arc<dyn RoomPeers>>,
    seen_in_room: &mut std::collections::HashSet<String>,
) -> anyhow::Result<()> {
    let token = config.tokens.token().await?;
    let url = coordinator_url(config, room, catalog.device_id(), signing_in)?;
    let mut request = url.as_str().into_client_request()?;
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse()?);
    let mut websocket_config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
    websocket_config.max_message_size = Some(1024 * 1024);
    websocket_config.max_frame_size = Some(1024 * 1024);
    let (socket, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async_with_config(request, Some(websocket_config), false),
    )
    .await??;
    let (mut write, mut read) = socket.split();
    let mut changes = catalog.subscribe();
    let mut advertised = if room.publishes_catalog() {
        let services = local_services_for_room(catalog, room);
        write
            .send(Message::Text(
                serde_json::json!({"type":"catalog", "services":services}).to_string(),
            ))
            .await?;
        services
    } else {
        Vec::new()
    };
    let mut ping = beat_interval(Duration::from_secs(10));
    let mut last_message = tokio::time::Instant::now();
    let mut probe: Option<tokio::time::Instant> = None;
    let mut negotiations = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = ping.tick() => {
                anyhow::ensure!(last_message.elapsed() < Duration::from_secs(40), "preview coordinator lease expired");
                write.send(Message::Text("ping".into())).await?;
            }
            _ = wake.notified() => {
                write.send(Message::Text("ping".into())).await?;
                probe = Some(tokio::time::Instant::now() + WAKE_PROBE);
            }
            _ = async { tokio::time::sleep_until(probe.unwrap_or_else(tokio::time::Instant::now)).await }, if probe.is_some() => {
                anyhow::bail!("preview coordinator didn't answer after a wake");
            }
            _ = changes.changed(), if room.publishes_catalog() => {
                let next = local_services_for_room(catalog, room);
                if next != advertised { write.send(Message::Text(serde_json::json!({"type":"catalog", "services":next}).to_string())).await?; advertised = next; }
            }
            Some(message) = outgoing.recv() => {
                write.send(Message::Text(serde_json::json!({"type":"signal", "to":message.to, "signal":message.signal}).to_string())).await?;
            }
            Some(_) = negotiations.join_next(), if !negotiations.is_empty() => {}
            message = read.next() => {
                let message = message.ok_or_else(|| anyhow::anyhow!("preview coordinator closed"))??;
                last_message = tokio::time::Instant::now();
                probe = None;
                match message {
                    Message::Text(text) if text == "pong" => {},
                    Message::Text(text) => {
                        anyhow::ensure!(text.len() <= 1024*1024, "oversized preview coordinator message");
                        match serde_json::from_str::<Incoming>(&text)? {
                            Incoming::Catalog { device, services } => {
                                if let Some(sighting) = peer_sighting {
                                    sighting(&device, room.chat_id());
                                }
                                if let Some(tracker) = room_peers {
                                    match tracker.on_catalog(&device, room) {
                                        SightingAction::Allow => {}
                                        SightingAction::ResetThenAllow => {
                                            peers.remove(&device).await;
                                            if !tracker.promote_org(&device) {
                                                continue;
                                            }
                                        }
                                        SightingAction::Reject => continue,
                                    }
                                }
                                seen_in_room.insert(device.clone());
                                match room {
                                    RoomTarget::Org => catalog.set_remote(&device, services)?,
                                    RoomTarget::SharedChat { chat_id, .. } => {
                                        catalog.set_remote_for_chat(chat_id, &device, services)?
                                    }
                                }
                            }
                            Incoming::Gone { device } => {
                                seen_in_room.remove(&device);
                                match room {
                                    RoomTarget::Org => catalog.remove_remote(&device),
                                    RoomTarget::SharedChat { chat_id, .. } => {
                                        catalog.remove_remote_for_chat(chat_id, &device)
                                    }
                                }
                                let revoked = match room_peers {
                                    Some(tracker) => tracker.on_gone(&device, room),
                                    None => {
                                        room.is_shared_chat()
                                            && !catalog.has_remote_device(&device)
                                    }
                                };
                                if revoked {
                                    peers.remove(&device).await;
                                } else if !catalog.has_remote_device(&device) {
                                    peers.gone(&device).await;
                                }
                            }
                            Incoming::Signal { from, signal } => {
                                if let Some(sighting) = peer_sighting {
                                    sighting(&from, room.chat_id());
                                }
                                if let Some(tracker) = room_peers {
                                    match tracker.on_signal(&from, room) {
                                        SightingAction::Allow => {}
                                        SightingAction::ResetThenAllow => {
                                            peers.remove(&from).await;
                                            if !tracker.promote_org(&from) {
                                                continue;
                                            }
                                        }
                                        SightingAction::Reject => {
                                            tracing::debug!(
                                                peer = %from,
                                                chat_id = ?room.chat_id(),
                                                "ignoring preview signal from unauthorized room"
                                            );
                                            continue;
                                        }
                                    }
                                }
                                seen_in_room.insert(from.clone());
                                anyhow::ensure!(negotiations.len() < 16, "too many concurrent preview negotiations");
                                let peers = peers.clone();
                                let tracker = room_peers.cloned();
                                let room_for_task = room.clone();
                                negotiations.spawn(async move {
                                    if let Some(tracker) = tracker.as_deref()
                                        && !tracker.allows_signal(&from, &room_for_task)
                                    {
                                        return;
                                    }
                                    if let Err(error) = peers.signal(&from, signal).await {
                                        tracing::debug!(%error, "preview negotiation failed");
                                    }
                                });
                            }
                        }
                    }
                    Message::Ping(bytes) => write.send(Message::Pong(bytes)).await?,
                    Message::Close(frame) => {
                        if frame
                            .as_ref()
                            .is_some_and(|frame| u16::from(frame.code) == 4403)
                        {
                            return Err(AccessRevoked.into());
                        }
                        anyhow::bail!("preview coordinator closed")
                    }
                    Message::Binary(_) => anyhow::bail!("application traffic is not allowed on preview signaling"),
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoToken;
    #[async_trait::async_trait]
    impl TokenSource for NoToken {
        async fn token(&self) -> anyhow::Result<String> {
            anyhow::bail!("unused")
        }
    }

    #[test]
    fn only_a_refusal_counts_as_losing_credentials() {
        use tokio_tungstenite::tungstenite::{Error, http::Response};
        let refusal = |status: u16| {
            anyhow::Error::from(Error::Http(
                Response::builder().status(status).body(None).unwrap(),
            ))
        };
        assert!(credentials_refused(&refusal(401)));
        assert!(credentials_refused(&refusal(403)));
        assert!(credentials_refused(&AccessRevoked.into()));
        assert!(!credentials_refused(&refusal(429)), "the device limit");
        assert!(!credentials_refused(&refusal(503)));
        assert!(!credentials_refused(&anyhow::anyhow!("preview coordinator closed")));
    }

    #[test]
    fn a_sign_in_joins_flagged_so_the_device_limit_lets_it_in() {
        let config = Config {
            edge_url: "https://edge.example".into(),
            org_id: "org".into(),
            tokens: Arc::new(NoToken),
        };
        assert_eq!(
            coordinator_url(&config, &RoomTarget::Org, "laptop", false)
                .unwrap()
                .as_str(),
            "wss://edge.example/preview/org/ws?device=laptop"
        );
        assert_eq!(
            coordinator_url(&config, &RoomTarget::Org, "laptop", true)
                .unwrap()
                .as_str(),
            "wss://edge.example/preview/org/ws?device=laptop&signIn=1"
        );
    }

    #[test]
    fn shared_chat_signaling_url_uses_per_chat_route_and_publisher_role() {
        let config = Config {
            edge_url: "https://edge.example".into(),
            org_id: "org-1".into(),
            tokens: Arc::new(NoToken),
        };
        let viewer_room = RoomTarget::SharedChat {
            chat_id: "chat-42".into(),
            publisher: false,
        };
        assert_eq!(
            config
                .coordinator_url_for(&viewer_room, "dev-view", false)
                .unwrap()
                .as_str(),
            "wss://edge.example/preview/chat/chat-42/ws?device=dev-view"
        );

        let publisher_room = RoomTarget::SharedChat {
            chat_id: "chat-42".into(),
            publisher: true,
        };
        assert_eq!(
            config
                .coordinator_url_for(&publisher_room, "dev-host", false)
                .unwrap()
                .as_str(),
            "wss://edge.example/preview/chat/chat-42/ws?device=dev-host&role=publisher"
        );
    }
}

fn beat_interval(period: Duration) -> tokio::time::Interval {
    let period_ns = period.as_nanos().max(1);
    let wall_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_nanos();
    let wait = Duration::from_nanos((period_ns - wall_ns % period_ns).min(u64::MAX as u128) as u64);
    let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + wait, period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval
}
