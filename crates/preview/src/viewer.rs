use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::catalog::Catalog;
use crate::mux::{BoxIo, Connector, Stream};
use crate::peer::Peers;
use crate::signaling;

const SUSPENSION_SURVIVES: Duration = Duration::from_secs(8);

struct Refuse;

#[async_trait::async_trait]
impl Connector for Refuse {
    async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
        anyhow::bail!("this device doesn't serve streams")
    }
}

#[derive(Clone)]
pub struct ViewerPeers {
    runtime: tokio::runtime::Handle,
    peers: Peers,
    wake: Arc<Notify>,
    changes: Arc<watch::Sender<u64>>,
    resting: Arc<watch::Sender<bool>>,
    stop: CancellationToken,
}

impl ViewerPeers {
    pub fn start(
        runtime: &tokio::runtime::Handle,
        device_id: String,
        device_name: String,
        catalog_file: PathBuf,
        signaling: signaling::Config,
    ) -> anyhow::Result<Self> {
        let catalog = Catalog::open(catalog_file, device_id.clone(), device_name)?;
        let stop = CancellationToken::new();
        let (peers, outgoing) = {
            let _entered = runtime.enter();
            Peers::new(device_id, Arc::new(Refuse), stop.child_token())
        };
        let wake = Arc::new(Notify::new());
        let (resting, rest) = watch::channel(false);
        runtime.spawn(signaling::run_unless_resting(
            signaling,
            catalog,
            peers.clone(),
            outgoing,
            stop.child_token(),
            wake.clone(),
            rest,
        ));
        Ok(Self {
            runtime: runtime.clone(),
            peers,
            wake,
            changes: Arc::new(watch::channel(0).0),
            resting: Arc::new(resting),
            stop,
        })
    }

    pub async fn ready(&self, device: &str) -> bool {
        self.peers.ready(device).await.is_some()
    }

    pub async fn open(&self, device: &str, service: &str) -> anyhow::Result<Stream> {
        self.peers.open(device, service, false).await
    }

    pub fn warm(&self, device: &str) {
        let peers = self.peers.clone();
        let device = device.to_owned();
        self.runtime.spawn(async move {
            if let Err(error) = peers.connect(&device).await {
                tracing::debug!(%error, "direct connection warm-up failed");
            }
        });
    }

    pub fn release_if_idle(&self, device: &str) {
        let peers = self.peers.clone();
        let device = device.to_owned();
        self.runtime.spawn(async move {
            if peers.ready(&device).await.is_some_and(|mux| mux.stream_count() == 0) {
                peers.remove(&device).await;
            }
        });
    }

    pub fn network_changed(&self) {
        let peers = self.peers.clone();
        let wake = self.wake.clone();
        let changes = self.changes.clone();
        self.runtime.spawn(async move {
            peers.clear().await;
            wake.notify_one();
            changes.send_modify(|n| *n += 1);
        });
    }

    pub fn foreground(&self, away: Duration) {
        if away >= SUSPENSION_SURVIVES {
            let peers = self.peers.clone();
            let wake = self.wake.clone();
            let changes = self.changes.clone();
            self.runtime.spawn(async move {
                peers.clear().await;
                wake.notify_one();
                changes.send_modify(|n| *n += 1);
            });
        } else {
            self.wake.notify_one();
            self.changes.send_modify(|n| *n += 1);
        }
    }

    pub fn rest(&self, rest: bool) {
        self.resting.send_replace(rest);
    }

    pub async fn changed(&self) {
        let mut changes = self.changes.subscribe();
        let _ = changes.changed().await;
    }

    pub fn stop(&self) {
        self.stop.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mux::BoxIo;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct Echo;
    #[async_trait::async_trait]
    impl Connector for Echo {
        async fn connect(&self, service: &str) -> anyhow::Result<BoxIo> {
            anyhow::ensure!(service == "svc", "unknown");
            let (a, mut b) = tokio::io::duplex(64 * 1024);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = b.read(&mut buf).await {
                    if n == 0 || b.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                let _ = b.shutdown().await;
            });
            Ok(Box::new(a))
        }
    }

    fn pair_viewer_and_host() -> (
        ViewerPeers,
        Peers,
        Arc<Notify>,
        [tokio::task::JoinHandle<()>; 2],
        CancellationToken,
    ) {
        let stop = CancellationToken::new();
        let (mut host, mut host_out) =
            Peers::new("device-a".into(), Arc::new(Echo), stop.child_token());
        let (mut viewer_peers, mut viewer_out) =
            Peers::new("device-b".into(), Arc::new(Refuse), stop.child_token());
        host.set_ice_servers(Vec::new()).unwrap();
        viewer_peers.set_ice_servers(Vec::new()).unwrap();
        host.set_udp_addrs(vec!["127.0.0.1:0".into()]).unwrap();
        viewer_peers
            .set_udp_addrs(vec!["127.0.0.1:0".into()])
            .unwrap();

        let to_viewer = viewer_peers.clone();
        let f1 = tokio::spawn(async move {
            while let Some(msg) = host_out.recv().await {
                let _ = to_viewer.signal("device-a", msg.signal).await;
            }
        });
        let to_host = host.clone();
        let f2 = tokio::spawn(async move {
            while let Some(msg) = viewer_out.recv().await {
                let _ = to_host.signal("device-b", msg.signal).await;
            }
        });

        let wake = Arc::new(Notify::new());
        let (resting, _rest) = watch::channel(false);
        let viewer = ViewerPeers {
            runtime: tokio::runtime::Handle::current(),
            peers: viewer_peers,
            wake: wake.clone(),
            changes: Arc::new(watch::channel(0).0),
            resting: Arc::new(resting),
            stop: stop.clone(),
        };
        (viewer, host, wake, [f1, f2], stop)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn network_changed_completes_peers_clear_before_firing_changed() {
        let (viewer, host, wake, forwards, stop) = pair_viewer_and_host();
        let mut s = tokio::time::timeout(Duration::from_secs(15), viewer.open("device-a", "svc"))
            .await
            .unwrap()
            .unwrap();
        s.write_all(b"ok").await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"ok");
        assert!(viewer.ready("device-a").await);

        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let changed = tokio::spawn({
            let viewer = viewer.clone();
            async move { viewer.changed().await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        viewer.network_changed();
        tokio::time::timeout(Duration::from_secs(5), changed)
            .await
            .expect("changed() must fire after network_changed()")
            .unwrap();
        // Crucial invariant: the instant changed() wakes, peers.clear().await MUST already be done!
        assert!(
            !viewer.ready("device-a").await,
            "peers.clear().await must complete before Direct::changed() fires"
        );
        tokio::time::timeout(Duration::from_secs(1), notified)
            .await
            .expect("wake must be notified");

        viewer.stop();
        stop.cancel();
        host.clear().await;
        forwards.iter().for_each(|h| h.abort());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn foreground_clears_peers_only_when_away_reaches_suspension_limit() {
        let (viewer, host, _wake, forwards, stop) = pair_viewer_and_host();
        let mut s = tokio::time::timeout(Duration::from_secs(15), viewer.open("device-a", "svc"))
            .await
            .unwrap()
            .unwrap();
        s.write_all(b"hi").await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        assert!(viewer.ready("device-a").await);

        // Short backgrounding (< 8s) fires changed() WITHOUT clearing the live peer.
        let short_changed = tokio::spawn({
            let viewer = viewer.clone();
            async move { viewer.changed().await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        viewer.foreground(SUSPENSION_SURVIVES - Duration::from_secs(1));
        tokio::time::timeout(Duration::from_secs(2), short_changed)
            .await
            .unwrap()
            .unwrap();
        assert!(
            viewer.ready("device-a").await,
            "short foreground must preserve live peer"
        );

        // Long backgrounding (>= 8s) clears peers BEFORE firing changed().
        let long_changed = tokio::spawn({
            let viewer = viewer.clone();
            async move { viewer.changed().await }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        viewer.foreground(SUSPENSION_SURVIVES);
        tokio::time::timeout(Duration::from_secs(5), long_changed)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !viewer.ready("device-a").await,
            "long foreground must finish peers.clear().await before changed() fires"
        );

        viewer.stop();
        stop.cancel();
        host.clear().await;
        forwards.iter().for_each(|h| h.abort());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn release_if_idle_keeps_busy_peer_and_drops_idle_peer() {
        let (viewer, host, _wake, forwards, stop) = pair_viewer_and_host();
        let stream = tokio::time::timeout(Duration::from_secs(15), viewer.open("device-a", "svc"))
            .await
            .unwrap()
            .unwrap();
        assert!(viewer.ready("device-a").await);

        // Active stream open -> release_if_idle must keep the peer.
        viewer.release_if_idle("device-a");
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            viewer.ready("device-a").await,
            "busy peer with active stream must not be released"
        );

        // Drop active stream -> stream_count reaches 0 -> release_if_idle removes the peer.
        drop(stream);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if viewer
                    .peers
                    .ready("device-a")
                    .await
                    .is_some_and(|m| m.stream_count() == 0)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        viewer.release_if_idle("device-a");
        tokio::time::timeout(Duration::from_secs(3), async {
            while viewer.ready("device-a").await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("idle peer must be removed by release_if_idle");

        viewer.stop();
        stop.cancel();
        host.clear().await;
        forwards.iter().for_each(|h| h.abort());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn warm_establishes_peer_and_rest_updates_state() {
        let (viewer, host, _wake, forwards, stop) = pair_viewer_and_host();
        assert!(!viewer.ready("device-a").await);
        viewer.warm("device-a");
        tokio::time::timeout(Duration::from_secs(15), async {
            while !viewer.ready("device-a").await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("warm() must establish peer connection");

        viewer.rest(true);
        assert!(*viewer.resting.borrow());
        viewer.rest(false);
        assert!(!*viewer.resting.borrow());

        viewer.stop();
        assert!(viewer.stop.is_cancelled());
        stop.cancel();
        host.clear().await;
        forwards.iter().for_each(|h| h.abort());
    }

    #[tokio::test]
    async fn start_connects_and_stops_cleanly_against_mock_coordinator() {
        struct StaticToken;
        #[async_trait::async_trait]
        impl signaling::TokenSource for StaticToken {
            async fn token(&self) -> anyhow::Result<String> {
                Ok("tok".into())
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connected = Arc::new(Notify::new());
        let connected_srv = connected.clone();
        let server = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await
                && let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await
            {
                connected_srv.notify_one();
                use futures::StreamExt;
                while ws.next().await.is_some() {}
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let viewer = ViewerPeers::start(
            &tokio::runtime::Handle::current(),
            "phone-1".into(),
            "Phone".into(),
            dir.path().join("names.json"),
            signaling::Config {
                edge_url: format!("http://{addr}"),
                org_id: "org-1".into(),
                tokens: Arc::new(StaticToken),
            },
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(3), connected.notified())
            .await
            .expect("ViewerPeers::start must connect to signaling coordinator");
        viewer.rest(true);
        viewer.stop();
        server.abort();
    }
}
