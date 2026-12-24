use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cielon_preview::catalog::Catalog;
use cielon_preview::mux::{self, BoxIo, Connector, Mux, PeerScoped, Transport};
use cielon_preview::peer::Peers;
use cielon_preview::proxy::{self, Router};
use cielon_preview::signaling::{self, Config, RoomTarget, TokenSource};
use cielon_preview::{PreviewService, Scope};
use cielon_proto::PreviewService as ProtoService;
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_util::sync::CancellationToken;

struct FlakyToken {
    fail_first: AtomicUsize,
    token: String,
}

impl FlakyToken {
    fn static_ok(token: &str) -> Arc<dyn TokenSource> {
        Arc::new(Self {
            fail_first: AtomicUsize::new(0),
            token: token.into(),
        })
    }

    fn fail_then_ok(failures: usize, token: &str) -> Arc<dyn TokenSource> {
        Arc::new(Self {
            fail_first: AtomicUsize::new(failures),
            token: token.into(),
        })
    }
}

#[async_trait::async_trait]
impl TokenSource for FlakyToken {
    async fn token(&self) -> anyhow::Result<String> {
        if self
            .fail_first
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            anyhow::bail!("token temporarily unavailable");
        }
        Ok(self.token.clone())
    }
}

fn sample_service(device: &str, id: &str, chat_id: Option<&str>) -> ProtoService {
    ProtoService {
        id: id.into(),
        project_id: "proj-1".into(),
        project_name: "proj".into(),
        project_cwd: "/work/proj".into(),
        device_id: device.into(),
        device_name: "Remote".into(),
        hostname: "remote.proj.localhost".into(),
        port: 4100,
        pid: 123,
        started_at: 100,
        name: "Dev".into(),
        process: "vite".into(),
        cwd: "/work/proj".into(),
        zeron_owned: true,
        chat_id: chat_id.map(str::to_owned),
    }
}

struct StubConnector;
#[async_trait::async_trait]
impl Connector for StubConnector {
    async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
        anyhow::bail!("unused")
    }
}

struct InMemoryTransport {
    tx: mpsc::Sender<Vec<u8>>,
    rx: tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
    delay: Duration,
}

impl InMemoryTransport {
    fn pair(cap: usize, delay: Duration) -> (Arc<Self>, Arc<Self>) {
        let (tx_a, rx_b) = mpsc::channel(cap);
        let (tx_b, rx_a) = mpsc::channel(cap);
        (
            Arc::new(Self {
                tx: tx_a,
                rx: tokio::sync::Mutex::new(rx_a),
                delay,
            }),
            Arc::new(Self {
                tx: tx_b,
                rx: tokio::sync::Mutex::new(rx_b),
                delay,
            }),
        )
    }
}

#[async_trait::async_trait]
impl Transport for InMemoryTransport {
    async fn send(&self, bytes: &[u8]) -> anyhow::Result<()> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.tx
            .send(bytes.to_vec())
            .await
            .map_err(|_| anyhow::anyhow!("closed"))
    }
    async fn receive(&self) -> anyhow::Result<Vec<u8>> {
        self.rx
            .lock()
            .await
            .recv()
            .await
            .ok_or_else(|| anyhow::anyhow!("closed"))
    }
}

#[tokio::test]
async fn rig_01_signaling_close_4403_revokes_remote_catalog() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let close_now = Arc::new(Notify::new());
    let close_srv = close_now.clone();
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_srv = connections.clone();

    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let n = conn_srv.fetch_add(1, Ordering::SeqCst);
            let close_srv = close_srv.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                if n == 0 {
                    let svc = sample_service("remote-host", "svc-1", None);
                    let _ = ws
                        .send(WsMessage::Text(
                            serde_json::json!({
                                "type": "catalog",
                                "device": "remote-host",
                                "services": [svc]
                            })
                            .to_string(),
                        ))
                        .await;
                    close_srv.notified().await;
                    let _ = ws
                        .send(WsMessage::Close(Some(CloseFrame {
                            code: CloseCode::Library(4403),
                            reason: "revoked".into(),
                        })))
                        .await;
                }
                while ws.next().await.is_some() {}
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(dir.path().join("names.json"), "me".into(), "Me".into()).unwrap();
    let stop = CancellationToken::new();
    let (peers, outgoing) = Peers::new("me".into(), Arc::new(StubConnector), stop.child_token());
    let task = tokio::spawn(signaling::run(
        Config {
            edge_url: format!("http://{addr}"),
            org_id: "org-1".into(),
            tokens: FlakyToken::static_ok("tok"),
        },
        catalog.clone(),
        peers,
        outgoing,
        stop.child_token(),
    ));

    let mut changes = catalog.subscribe();
    tokio::time::timeout(
        Duration::from_secs(5),
        changes.wait_for(|s| s.services.iter().any(|svc| svc.id == "svc-1")),
    )
    .await
    .expect("remote service received")
    .unwrap();

    close_now.notify_one();
    tokio::time::timeout(
        Duration::from_secs(5),
        changes.wait_for(|s| s.services.is_empty()),
    )
    .await
    .expect("4403 access revoked must clear remote catalog")
    .unwrap();

    stop.cancel();
    let _ = task.await;
    server.abort();
}

#[tokio::test]
async fn rig_02_signaling_recovers_after_token_failure_and_wake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                let svc = sample_service("peer-b", "svc-ok", None);
                let _ = ws
                    .send(WsMessage::Text(
                        serde_json::json!({
                            "type": "catalog",
                            "device": "peer-b",
                            "services": [svc]
                        })
                        .to_string(),
                    ))
                    .await;
                while ws.next().await.is_some() {}
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(dir.path().join("names.json"), "me".into(), "Me".into()).unwrap();
    let stop = CancellationToken::new();
    let wake = Arc::new(Notify::new());
    let (peers, outgoing) = Peers::new("me".into(), Arc::new(StubConnector), stop.child_token());
    let task = tokio::spawn(signaling::run_with_wake(
        Config {
            edge_url: format!("http://{addr}"),
            org_id: "org-1".into(),
            tokens: FlakyToken::fail_then_ok(1, "tok"),
        },
        catalog.clone(),
        peers,
        outgoing,
        stop.child_token(),
        wake.clone(),
    ));

    tokio::time::sleep(Duration::from_millis(50)).await;
    wake.notify_one();
    let mut changes = catalog.subscribe();
    tokio::time::timeout(
        Duration::from_secs(5),
        changes.wait_for(|s| s.services.iter().any(|svc| svc.id == "svc-ok")),
    )
    .await
    .expect("signaling must reconnect after transient token failure when woken")
    .unwrap();

    stop.cancel();
    let _ = task.await;
    server.abort();
}

#[tokio::test]
async fn rig_03_signaling_wake_probe_disconnects_blackholed_coordinator() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_srv = connections.clone();

    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let n = conn_srv.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                if n == 0 {
                    // Blackhole pings on the first socket so WAKE_PROBE (2.5s) trips.
                    while ws.next().await.is_some() {}
                } else {
                    let svc = sample_service("peer-reconnected", "svc-2", None);
                    let _ = ws
                        .send(WsMessage::Text(
                            serde_json::json!({
                                "type": "catalog",
                                "device": "peer-reconnected",
                                "services": [svc]
                            })
                            .to_string(),
                        ))
                        .await;
                    while ws.next().await.is_some() {}
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(dir.path().join("names.json"), "me".into(), "Me".into()).unwrap();
    let stop = CancellationToken::new();
    let wake = Arc::new(Notify::new());
    let (peers, outgoing) = Peers::new("me".into(), Arc::new(StubConnector), stop.child_token());
    let task = tokio::spawn(signaling::run_with_wake(
        Config {
            edge_url: format!("http://{addr}"),
            org_id: "org-1".into(),
            tokens: FlakyToken::static_ok("tok"),
        },
        catalog.clone(),
        peers,
        outgoing,
        stop.child_token(),
        wake.clone(),
    ));

    tokio::time::timeout(Duration::from_secs(3), async {
        while connections.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // Trigger wake probe -> first socket ignores ping -> drops after 2.5s -> reconnects!
    wake.notify_one();
    tokio::time::sleep(Duration::from_millis(2800)).await;
    wake.notify_one();

    let mut changes = catalog.subscribe();
    tokio::time::timeout(
        Duration::from_secs(5),
        changes.wait_for(|s| s.services.iter().any(|svc| svc.id == "svc-2")),
    )
    .await
    .expect("unresponsive coordinator must reconnect after wake probe timeout")
    .unwrap();

    stop.cancel();
    let _ = task.await;
    server.abort();
}

#[tokio::test]
async fn rig_04_shared_chat_gone_removes_remote_catalog_entry() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let send_gone = Arc::new(Notify::new());
    let send_gone_srv = send_gone.clone();

    let server = tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await
            && let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await
        {
            let svc = sample_service("host-x", "svc-chat", Some("chat-9"));
            let _ = ws
                .send(WsMessage::Text(
                    serde_json::json!({
                        "type": "catalog",
                        "device": "host-x",
                        "services": [svc]
                    })
                    .to_string(),
                ))
                .await;
            send_gone_srv.notified().await;
            let _ = ws
                .send(WsMessage::Text(
                    serde_json::json!({
                        "type": "gone",
                        "device": "host-x"
                    })
                    .to_string(),
                ))
                .await;
            while ws.next().await.is_some() {}
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let catalog = Catalog::open(dir.path().join("names.json"), "viewer".into(), "Viewer".into()).unwrap();
    let stop = CancellationToken::new();
    let (peers, outgoing) = Peers::new("viewer".into(), Arc::new(StubConnector), stop.child_token());
    let task = tokio::spawn(signaling::run_room(
        Config {
            edge_url: format!("http://{addr}"),
            org_id: "org-1".into(),
            tokens: FlakyToken::static_ok("tok"),
        },
        RoomTarget::SharedChat {
            chat_id: "chat-9".into(),
            publisher: false,
        },
        catalog.clone(),
        peers,
        outgoing,
        stop.child_token(),
        Arc::new(Notify::new()),
        Arc::new(|| false),
        None,
    ));

    let mut changes = catalog.subscribe();
    tokio::time::timeout(
        Duration::from_secs(3),
        changes.wait_for(|s| s.services.iter().any(|svc| svc.id == "svc-chat")),
    )
    .await
    .unwrap()
    .unwrap();

    send_gone.notify_one();
    tokio::time::timeout(
        Duration::from_secs(3),
        changes.wait_for(|s| s.services.is_empty()),
    )
    .await
    .expect("Gone message must clear shared chat remote catalog")
    .unwrap();

    stop.cancel();
    let _ = task.await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rig_05_preview_service_shared_chat_rewritten_viewer_id_e2e_through_mock_edge() {
    // Simulates Edge's `preview-route.ts` behavior: non-publisher shared-chat viewers get
    // rewritten to `viewer_<16hex>_<device>` on the wire without being told their assigned ID!
    // Uses viewer local ID `"a-guest"` < host `"b-host"` so viewer initiates with `"offer"`
    // while host sees `from = "viewer_0123456789abcdef_a-guest"` (> `"b-host"`!).
    #[derive(Default)]
    struct EdgeRoom {
        peers: HashMap<String, mpsc::UnboundedSender<String>>,
        catalogs: HashMap<String, serde_json::Value>,
    }

    let rooms: Arc<tokio::sync::Mutex<HashMap<String, EdgeRoom>>> = Default::default();
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = ws_listener.local_addr().unwrap();
    let rooms_srv = rooms.clone();
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = ws_listener.accept().await {
            let rooms_srv = rooms_srv.clone();
            tokio::spawn(async move {
                let captured = Arc::new(Mutex::new((String::new(), String::new(), false)));
                let captured_cb = captured.clone();
                let Ok(ws) = tokio_tungstenite::accept_hdr_async(
                    stream,
                    move |req: &Request, resp: Response| {
                        let path = req.uri().path().to_owned();
                        let query = req.uri().query().unwrap_or_default();
                        let mut device = String::new();
                        let mut publisher = false;
                        for (k, v) in query.split('&').filter_map(|p| p.split_once('=')) {
                            if k == "device" {
                                device = v.to_owned();
                            } else if k == "role" && v == "publisher" {
                                publisher = true;
                            }
                        }
                        // Rewrite non-publisher shared-chat viewer ID just like Edge preview-route.ts!
                        let wire_device = if path.starts_with("/preview/chat/") && !publisher {
                            format!("viewer_0123456789abcdef_{device}")
                        } else {
                            device
                        };
                        *captured_cb.lock().unwrap() = (path, wire_device, publisher);
                        Ok(resp)
                    },
                )
                .await
                else {
                    return;
                };
                let (room_path, device, _publisher) = captured.lock().unwrap().clone();
                let (mut write, mut read) = ws.split();
                let (tx, mut rx) = mpsc::unbounded_channel::<String>();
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
                    let WsMessage::Text(text) = msg else { continue };
                    if text == "ping" {
                        let _ = tx.send("pong".into());
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    match val["type"].as_str() {
                        Some("catalog") => {
                            let services = val["services"].clone();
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
                            let Some(to) = val["to"].as_str() else { continue };
                            let out = serde_json::json!({
                                "type": "signal",
                                "from": device,
                                "signal": val["signal"],
                            })
                            .to_string();
                            let map = rooms_srv.lock().await;
                            if let Some(peer_tx) = map.get(&room_path).and_then(|r| r.peers.get(to))
                            {
                                let _ = peer_tx.send(out);
                            }
                        }
                        _ => {}
                    }
                }
                writer.abort();
            });
        }
    });

    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let backend_addr = backend.local_addr().unwrap();
    let backend_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = backend.accept().await {
            tokio::spawn(async move {
                let _ = s.write_all(b"rewritten-ok").await;
                let _ = s.shutdown().await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let host =
        PreviewService::new(dir.path().join("host.json"), "b-host".into(), "Host".into()).unwrap();
    let pid = std::process::id();
    let started_at = cielon_preview::discovery::current_process_started_at();
    let listener = cielon_preview::discovery::Listener {
        pid,
        parent: 1,
        cwd: "/work/shared".into(),
        args: vec!["node".into(), "vite".into()],
        started_at,
        address: backend_addr,
        zeron_owned: true,
        origin: Some("chat:chat-edge".into()),
        chat_id: Some("chat-edge".into()),
        signing_in: false,
        test_run: false,
    };
    // Seed then wait for initial empty scan to park.
    host.catalog()
        .replace_local(vec![("/work/boot".into(), listener.clone())])
        .unwrap();
    let mut host_changes = host.catalog().subscribe();
    host.start(
        Arc::new(Scope::default),
        Some(Config {
            edge_url: format!("http://{ws_addr}"),
            org_id: "org-h".into(),
            tokens: FlakyToken::static_ok("tok"),
        }),
    )
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        host_changes.wait_for(|s| s.services.is_empty()),
    )
    .await
    .unwrap()
    .unwrap();
    host.catalog()
        .replace_local(vec![("/work/shared".into(), listener)])
        .unwrap();
    let svc_id = host.catalog().local_services()[0].id.clone();
    host.sync_shared_chats(vec![("chat-edge".into(), true)]);

    let guest = PreviewService::new(
        dir.path().join("guest.json"),
        "a-guest".into(),
        "Guest".into(),
    )
    .unwrap();
    guest
        .start(
            Arc::new(Scope::default),
            Some(Config {
                edge_url: format!("http://{ws_addr}"),
                org_id: "org-g".into(),
                tokens: FlakyToken::static_ok("tok"),
            }),
        )
        .await
        .unwrap();
    guest.sync_shared_chats(vec![("chat-edge".into(), false)]);

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if guest
                .catalog()
                .snapshot()
                .services
                .iter()
                .any(|s| s.id == svc_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("guest saw shared service");

    let mut stream = tokio::time::timeout(
        Duration::from_secs(20),
        guest.open_peer_stream("b-host", &svc_id),
    )
    .await
    .expect("rewritten viewer paired with publisher in time")
    .expect("rewritten viewer opened stream");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert_eq!(reply, "rewritten-ok");

    guest.shutdown().await;
    host.shutdown().await;
    backend_task.abort();
    server.abort();
}

#[tokio::test]
async fn rig_06_mux_over_custom_in_memory_transport_and_proxy_http_round_trip() {
    struct StaticHttp(Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl Connector for StaticHttp {
        async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
            self.0.store(true, Ordering::SeqCst);
            let (client, mut server) = tokio::io::duplex(16 * 1024);
            tokio::spawn(async move {
                let mut req = [0u8; 2048];
                let _ = server.read(&mut req).await;
                let _ = server
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\npreview-rig",
                    )
                    .await;
                let _ = server.shutdown().await;
            });
            Ok(Box::new(client))
        }
    }

    let stop = CancellationToken::new();
    let hit = Arc::new(AtomicBool::new(false));
    let conn: Arc<dyn Connector> = Arc::new(StaticHttp(hit.clone()));
    let (ta, tb) = InMemoryTransport::pair(8, Duration::from_millis(2));
    let client_mux = Mux::start(ta, conn.clone(), true, stop.child_token());
    let _server_mux = Mux::start(
        tb,
        Arc::new(PeerScoped::new("peer-a", conn.clone())),
        false,
        stop.child_token(),
    );

    let dir = tempfile::tempdir().unwrap();
    let catalog =
        Catalog::open(dir.path().join("names.json"), "local".into(), "Local".into()).unwrap();
    catalog
        .replace_local(vec![(
            "/work/app".into(),
            cielon_preview::discovery::Listener {
                pid: 1,
                parent: 1,
                cwd: "/work/app".into(),
                args: vec!["node".into()],
                started_at: 1,
                address: ([127, 0, 0, 1], 4000).into(),
                zeron_owned: true,
                origin: Some("chat:c1".into()),
                chat_id: Some("c1".into()),
                signing_in: false,
                test_run: false,
            },
        )])
        .unwrap();
    let hostname = catalog.snapshot().services[0].hostname.clone();
    let (peers, _) = Peers::new("local".into(), conn, stop.child_token());
    let (port, _listeners) = proxy::serve(
        Router {
            catalog: catalog.clone(),
            local: client_mux,
            peers,
        },
        0,
        stop.child_token(),
    )
    .await
    .unwrap();
    catalog.set_proxy_status(port, None);

    let mut sock = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    sock.write_all(
        format!("GET / HTTP/1.1\r\nHost: {hostname}:{port}\r\nConnection: close\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    let mut resp = String::new();
    sock.read_to_string(&mut resp).await.unwrap();
    assert!(resp.starts_with("HTTP/1.1 200") && resp.ends_with("preview-rig"));
    assert!(hit.load(Ordering::SeqCst));
    let _ = mux::local(Arc::new(StubConnector), stop.child_token()).unwrap();
    stop.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rig_07_dual_room_org_revocation_closes_live_webrtc_peer_while_shared_chat_stays_open() {
    #[derive(Default)]
    struct RoomState {
        peers: HashMap<String, mpsc::UnboundedSender<WsMessage>>,
        catalogs: HashMap<String, serde_json::Value>,
    }

    let rooms: Arc<tokio::sync::Mutex<HashMap<String, RoomState>>> = Default::default();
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
                let (tx, mut rx) = mpsc::unbounded_channel::<WsMessage>();
                {
                    let mut map = rooms_srv.lock().await;
                    let room = map.entry(room_path.clone()).or_default();
                    for (other, services) in &room.catalogs {
                        if other != &device {
                            let _ = tx.send(WsMessage::Text(
                                serde_json::json!({
                                    "type": "catalog",
                                    "device": other,
                                    "services": services,
                                })
                                .to_string(),
                            ));
                        }
                    }
                    room.peers.insert(device.clone(), tx.clone());
                }
                let writer = tokio::spawn(async move {
                    while let Some(msg) = rx.recv().await {
                        let is_close = matches!(msg, WsMessage::Close(_));
                        if write.send(msg).await.is_err() || is_close {
                            break;
                        }
                    }
                });
                while let Some(Ok(msg)) = read.next().await {
                    let WsMessage::Text(text) = msg else { continue };
                    if text == "ping" {
                        let _ = tx.send(WsMessage::Text("pong".into()));
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    match val["type"].as_str() {
                        Some("catalog") => {
                            let services = val["services"].clone();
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
                                    let _ = peer_tx.send(WsMessage::Text(out.clone()));
                                }
                            }
                        }
                        Some("signal") => {
                            let Some(to) = val["to"].as_str() else { continue };
                            let out = serde_json::json!({
                                "type": "signal",
                                "from": device,
                                "signal": val["signal"],
                            })
                            .to_string();
                            let map = rooms_srv.lock().await;
                            if let Some(peer_tx) = map.get(&room_path).and_then(|r| r.peers.get(to))
                            {
                                let _ = peer_tx.send(WsMessage::Text(out));
                            }
                        }
                        _ => {}
                    }
                }
                writer.abort();
            });
        }
    });

    struct EchoTerm;
    #[async_trait::async_trait]
    impl Connector for EchoTerm {
        async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
            let (a, mut b) = tokio::io::duplex(4096);
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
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

    let dir = tempfile::tempdir().unwrap();
    let host =
        PreviewService::new(dir.path().join("host.json"), "host-a".into(), "Host".into()).unwrap();
    host.serve_streams("term:", Arc::new(EchoTerm));
    let client =
        PreviewService::new(dir.path().join("client.json"), "client-b".into(), "Client".into())
            .unwrap();

    for svc in [&host, &client] {
        svc.start(
            Arc::new(Scope::default),
            Some(Config {
                edge_url: format!("http://{ws_addr}"),
                org_id: "org-shared".into(),
                tokens: FlakyToken::static_ok("tok"),
            }),
        )
        .await
        .unwrap();
    }
    // Both devices are in the Org room AND in the same SharedChat room (dual-room peer!).
    host.sync_shared_chats(vec![("chat-dual".into(), true)]);
    client.sync_shared_chats(vec![("chat-dual".into(), false)]);

    // Wait until host sees client-b as an Org peer, then open a live `term:` stream.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !host.is_org_peer("client-b") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("client-b became org peer");

    let mut term = tokio::time::timeout(
        Duration::from_secs(20),
        client.open_peer_stream("host-a", "term:t1"),
    )
    .await
    .unwrap()
    .unwrap();
    term.write_all(b"ping").await.unwrap();
    let mut got = [0u8; 4];
    term.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"ping");
    assert!(host.peer_ready("client-b").await);

    // Revoke host's Org room with WS 4403 while SharedChat room stays completely open!
    {
        let map = rooms.lock().await;
        if let Some(org_room) = map.get("/preview/org-shared/ws")
            && let Some(host_tx) = org_room.peers.get("host-a")
        {
            let _ = host_tx.send(WsMessage::Close(Some(CloseFrame {
                code: CloseCode::Library(4403),
                reason: "org_revoked".into(),
            })));
        }
    }

    // Dual-room peer MUST be immediately closed on host despite remaining in SharedChat!
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.peer_ready("client-b").await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("org revocation must close active dual-room peer connection immediately");

    client.shutdown().await;
    host.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rig_08_stalled_shared_chat_room_does_not_block_org_signaling_dispatch() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let org_signal_received = Arc::new(Notify::new());
    let org_sig_srv = org_signal_received.clone();
    let chat_connected = Arc::new(Notify::new());
    let chat_conn_srv = chat_connected.clone();
    let org_connected = Arc::new(Notify::new());
    let org_conn_srv = org_connected.clone();

    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let org_sig_srv = org_sig_srv.clone();
            let chat_conn_srv = chat_conn_srv.clone();
            let org_conn_srv = org_conn_srv.clone();
            tokio::spawn(async move {
                let captured = Arc::new(Mutex::new(String::new()));
                let captured_cb = captured.clone();
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(
                    stream,
                    move |req: &Request, resp: Response| {
                        *captured_cb.lock().unwrap() = req.uri().path().to_owned();
                        Ok(resp)
                    },
                )
                .await
                else {
                    return;
                };
                let path = captured.lock().unwrap().clone();
                if path == "/preview/chat/chat-stalled/ws" {
                    let svc = sample_service("stalled-peer", "svc-stalled", Some("chat-stalled"));
                    let _ = ws
                        .send(WsMessage::Text(
                            serde_json::json!({
                                "type": "catalog",
                                "device": "stalled-peer",
                                "services": [svc]
                            })
                            .to_string(),
                        ))
                        .await;
                    chat_conn_srv.notify_one();
                    // Hold open without acknowledging or draining further.
                    futures::future::pending::<()>().await;
                } else if path == "/preview/org-fast/ws" {
                    let svc = sample_service("org-peer", "svc-org", None);
                    let _ = ws
                        .send(WsMessage::Text(
                            serde_json::json!({
                                "type": "catalog",
                                "device": "org-peer",
                                "services": [svc]
                            })
                            .to_string(),
                        ))
                        .await;
                    org_conn_srv.notify_one();
                    while let Some(Ok(WsMessage::Text(text))) = ws.next().await {
                        if text.contains("\"type\":\"signal\"") && text.contains("\"org-peer\"") {
                            org_sig_srv.notify_one();
                        }
                    }
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let svc =
        PreviewService::new(dir.path().join("svc.json"), "a-me".into(), "Me".into()).unwrap();
    svc.start(
        Arc::new(Scope::default),
        Some(Config {
            edge_url: format!("http://{addr}"),
            org_id: "org-fast".into(),
            tokens: FlakyToken::static_ok("tok"),
        }),
    )
    .await
    .unwrap();
    svc.sync_shared_chats(vec![("chat-stalled".into(), false)]);

    tokio::time::timeout(Duration::from_secs(3), chat_connected.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), org_connected.notified())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Trigger outgoing signaling to both the stalled shared chat AND the healthy org peer.
    svc.warm_peer("stalled-peer");
    svc.warm_peer("org-peer");

    tokio::time::timeout(Duration::from_secs(5), org_signal_received.notified())
        .await
        .expect("org outgoing signal must not be HOL-blocked by stalled shared-chat room");

    svc.shutdown().await;
    server.abort();
}
