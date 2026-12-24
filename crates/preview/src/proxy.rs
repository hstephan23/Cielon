use crate::{
    catalog::Catalog,
    mux::{Mux, Stream},
    peer::Peers,
};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response, StatusCode,
    body::Incoming,
    header::{self, HeaderMap, HeaderValue},
};
use hyper_util::rt::TokioIo;
use std::{convert::Infallible, sync::Arc};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

type Body = UnsyncBoxBody<Bytes, hyper::Error>;
fn tunnel_slot() -> anyhow::Result<tokio::sync::SemaphorePermit<'static>> {
    static TUNNELS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(128);
    Ok(TUNNELS.try_acquire()?)
}
#[derive(Clone)]
pub struct Router {
    pub catalog: Catalog,
    pub local: Mux,
    pub peers: Peers,
}
impl Router {
    async fn open(&self, device: &str, service: &str, websocket: bool) -> anyhow::Result<Stream> {
        if device == self.catalog.device_id() {
            self.local.open(service, websocket).await
        } else {
            self.peers.open(device, service, websocket).await
        }
    }
    async fn connect_loopback(
        &self,
        mut request: Request<Incoming>,
    ) -> anyhow::Result<Response<Body>> {
        let authority = request
            .uri()
            .authority()
            .ok_or_else(|| anyhow::anyhow!("invalid preview CONNECT"))?;
        let port = self.catalog.snapshot().proxy_port;
        anyhow::ensure!(
            !authority.as_str().contains('@')
                && authority.port_u16() == Some(port)
                && self
                    .catalog
                    .by_hostname(&authority.host().to_ascii_lowercase())
                    .is_some(),
            "unknown preview CONNECT target"
        );
        let permit = tunnel_slot()?;
        let lifecycle = self.local.clone();
        let router = self.clone();
        let upgrade = hyper::upgrade::on(&mut request);
        tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                _ = lifecycle.closed() => {},
                _ = async {
                    if let Ok(browser) = upgrade.await {
                        let service = hyper::service::service_fn(move |request| {
                            let router = router.clone();
                            async move {
                                Ok::<_, Infallible>(
                                    router
                                        .handle_tunneled(request)
                                        .await
                                        .unwrap_or_else(|e| error(e.to_string())),
                                )
                            }
                        });
                        let mut builder = hyper::server::conn::http1::Builder::new();
                        builder
                            .timer(hyper_util::rt::TokioTimer::new())
                            .header_read_timeout(std::time::Duration::from_secs(15));
                        let _ = builder
                            .serve_connection(browser, service)
                            .with_upgrades()
                            .await;
                    }
                } => {}
            }
        });
        Ok(Response::new(
            Full::new(Bytes::new())
                .map_err(|never: Infallible| match never {})
                .boxed_unsync(),
        ))
    }
    async fn request(&self, request: Request<Incoming>) -> anyhow::Result<Response<Body>> {
        if request.method() == hyper::Method::CONNECT {
            return self.connect_loopback(request).await;
        }
        self.handle_http(request).await
    }
    async fn handle_tunneled(&self, request: Request<Incoming>) -> anyhow::Result<Response<Body>> {
        anyhow::ensure!(
            request.method() != hyper::Method::CONNECT,
            "nested preview CONNECT is not allowed"
        );
        self.handle_http(request).await
    }
    async fn handle_http(&self, mut request: Request<Incoming>) -> anyhow::Result<Response<Body>> {
        anyhow::ensure!(
            request.uri().scheme().is_none(),
            "only origin-form HTTP requests are supported"
        );
        let host = request
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .ok_or_else(|| anyhow::anyhow!("missing preview hostname"))?
            .to_ascii_lowercase();
        let authority = parse_host_authority(&host, self.catalog.snapshot().proxy_port)?;
        let service = self.catalog.by_hostname(authority.host()).ok_or_else(|| {
            anyhow::anyhow!(
                "This preview is not running. Start the project's dev server and try again."
            )
        })?;
        let upgrade = request
            .headers()
            .get(header::UPGRADE)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
            && connection_has(request.headers(), "upgrade");
        let tunnel_permit = upgrade.then(tunnel_slot).transpose()?;
        let browser_upgrade = upgrade.then(|| hyper::upgrade::on(&mut request));
        let upstream_host = format!("localhost:{}", service.port);
        let preview_origin = format!("http://{host}");
        strip_hop_headers(request.headers_mut(), upgrade);
        request
            .headers_mut()
            .insert(header::HOST, HeaderValue::from_str(&host)?);
        request
            .headers_mut()
            .insert("x-forwarded-host", HeaderValue::from_str(&host)?);
        request
            .headers_mut()
            .insert("x-forwarded-proto", HeaderValue::from_static("http"));
        request.headers_mut().remove(header::PROXY_AUTHORIZATION);
        let stream = self.open(&service.device_id, &service.id, upgrade).await?;
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        let connection = tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        });
        let guard = AbortOnDrop(Some(connection.abort_handle()));
        let mut response = sender.send_request(request).await?;
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            anyhow::ensure!(upgrade, "unsolicited server upgrade");
            let server_upgrade = hyper::upgrade::on(&mut response);
            let browser_upgrade = browser_upgrade.unwrap();
            let lifecycle = self.local.clone();
            tokio::spawn(async move {
                let _guard = guard;
                let _permit = tunnel_permit;
                tokio::select! { _ = lifecycle.closed() => {}, _ = async {
                    if let Ok((browser, server)) = tokio::try_join!(browser_upgrade, server_upgrade) {
                        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(browser), &mut TokioIo::new(server)).await;
                    }
                } => {} }
            });
        } else {
            let (mut parts, body) = response.into_parts();
            strip_hop_headers(&mut parts.headers, false);
            rewrite_location(&mut parts.headers, &upstream_host, &preview_origin);
            return Ok(Response::from_parts(
                parts,
                GuardedBody {
                    body,
                    _guard: guard,
                }
                .boxed_unsync(),
            ));
        }
        strip_hop_headers(response.headers_mut(), true);
        Ok(response.map(BodyExt::boxed_unsync))
    }
}
struct AbortOnDrop(Option<tokio::task::AbortHandle>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}
struct GuardedBody {
    body: Incoming,
    _guard: AbortOnDrop,
}
impl hyper::body::Body for GuardedBody {
    type Data = Bytes;
    type Error = hyper::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        std::pin::Pin::new(&mut self.body).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}
fn connection_has(headers: &HeaderMap, token: &str) -> bool {
    headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|v| v.trim().eq_ignore_ascii_case(token))
}
fn strip_hop_headers(headers: &mut HeaderMap, upgrade: bool) {
    let nominated: Vec<String> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .collect();
    for name in nominated {
        if !(upgrade && name == "upgrade") {
            headers.remove(name);
        }
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
    ] {
        headers.remove(name);
    }
    if upgrade {
        headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    } else {
        headers.remove(header::UPGRADE);
    }
}
fn rewrite_location(headers: &mut HeaderMap, upstream: &str, preview: &str) {
    if let Some(value) = headers.get(header::LOCATION).and_then(|v| v.to_str().ok()) {
        let prefix = format!("http://{upstream}");
        if let Some(path) = value.strip_prefix(&prefix).filter(|path| {
            path.is_empty()
                || path.starts_with('/')
                || path.starts_with('?')
                || path.starts_with('#')
        }) {
            if let Ok(value) = HeaderValue::from_str(&format!("{preview}{path}")) {
                headers.insert(header::LOCATION, value);
            }
        }
    }
}
fn error(message: String) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from(message))
            .map_err(|never: Infallible| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = StatusCode::BAD_GATEWAY;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
fn parse_host_authority(
    host: &str,
    expected_port: u16,
) -> anyhow::Result<hyper::http::uri::Authority> {
    anyhow::ensure!(!host.contains('@'), "invalid preview hostname");
    let authority: hyper::http::uri::Authority = host.parse()?;
    anyhow::ensure!(
        authority.port_u16().unwrap_or(80) == expected_port,
        "incorrect preview proxy port"
    );
    Ok(authority)
}

fn ipv6_unavailable(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Networking::WinSock::{
            WSAEADDRNOTAVAIL, WSAEAFNOSUPPORT, WSAEPROTONOSUPPORT,
        };
        if matches!(
            error.raw_os_error(),
            Some(WSAEAFNOSUPPORT | WSAEPROTONOSUPPORT | WSAEADDRNOTAVAIL)
        ) {
            return true;
        }
    }
    matches!(
        error.raw_os_error(),
        Some(libc::EAFNOSUPPORT | libc::EPROTONOSUPPORT | libc::EADDRNOTAVAIL)
    )
}

pub async fn serve(
    router: Router,
    port: u16,
    stop: CancellationToken,
) -> anyhow::Result<(u16, Vec<tokio::task::JoinHandle<()>>)> {
    let v4 = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let port = v4.local_addr()?.port();
    let mut sockets = vec![v4];
    match TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port)).await {
        Ok(v6) => sockets.push(v6),
        Err(error) if ipv6_unavailable(&error) => {}
        Err(error) => return Err(error.into()),
    }
    let slots = Arc::new(tokio::sync::Semaphore::new(128));
    let mut listeners = Vec::new();
    for listener in sockets {
        let router = router.clone();
        let stop = stop.clone();
        let slots = slots.clone();
        listeners.push(tokio::spawn(async move {
            loop {
                let accepted = tokio::select! { _ = stop.cancelled() => break, result = listener.accept() => result };
                let Ok((socket, _)) = accepted else { break; };
                let Ok(permit) = slots.clone().try_acquire_owned() else { drop(socket); continue; };
                let router = router.clone(); let stop = stop.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let service = hyper::service::service_fn(move |request| {
                        let router = router.clone();
                        async move { Ok::<_, Infallible>(router.request(request).await.unwrap_or_else(|e| error(e.to_string()))) }
                    });
                    let mut builder = hyper::server::conn::http1::Builder::new();
                    builder.timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(std::time::Duration::from_secs(15));
                    tokio::select! { _ = stop.cancelled() => {}, _ = builder.serve_connection(TokioIo::new(socket), service).with_upgrades() => {} }
                });
            }
        }));
    }
    Ok((port, listeners))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        discovery::Listener,
        mux::{self, BoxIo, Connector},
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn host_header_with_userinfo_is_rejected() {
        assert!(parse_host_authority("evil.com@foo.localhost:27690", 27690).is_err());
        assert!(parse_host_authority("user:pass@foo.localhost:27690", 27690).is_err());
        assert!(parse_host_authority("@foo.localhost:27690", 27690).is_err());
        let ok = parse_host_authority("foo.localhost:27690", 27690).unwrap();
        assert_eq!(ok.host(), "foo.localhost");
        assert_eq!(ok.port_u16(), Some(27690));
    }

    #[test]
    fn ipv6_unavailable_recognizes_platform_error_codes() {
        for code in [
            libc::EAFNOSUPPORT,
            libc::EPROTONOSUPPORT,
            libc::EADDRNOTAVAIL,
        ] {
            assert!(ipv6_unavailable(&std::io::Error::from_raw_os_error(code)));
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Networking::WinSock::{
                WSAEADDRNOTAVAIL, WSAEAFNOSUPPORT, WSAEPROTONOSUPPORT,
            };
            for code in [WSAEAFNOSUPPORT, WSAEPROTONOSUPPORT, WSAEADDRNOTAVAIL] {
                assert!(ipv6_unavailable(&std::io::Error::from_raw_os_error(code)));
            }
        }
        assert!(!ipv6_unavailable(&std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "in use"
        )));
    }

    #[tokio::test]
    async fn proxy_rejects_host_header_with_userinfo() {
        struct RecordingConnector(Arc<AtomicBool>);
        #[async_trait::async_trait]
        impl Connector for RecordingConnector {
            async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
                self.0.store(true, Ordering::SeqCst);
                anyhow::bail!("should never be dialed")
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(
            temp.path().join("names.json"),
            "local".into(),
            "Laptop".into(),
        )
        .unwrap();
        catalog
            .replace_local(vec![(
                "/work/foo".into(),
                Listener {
                    pid: 1,
                    parent: 1,
                    cwd: "/work/foo".into(),
                    args: vec!["node".into(), "vite".into()],
                    started_at: 1,
                    address: ([127, 0, 0, 1], 4000).into(),
                    zeron_owned: true,
                    origin: Some("chat:chat".into()),
                    chat_id: Some("chat".into()),
                    signing_in: false,
                    test_run: false,
                },
            )])
            .unwrap();
        let hostname = catalog.snapshot().services[0].hostname.clone();
        let dialed = Arc::new(AtomicBool::new(false));
        let connector: Arc<dyn Connector> = Arc::new(RecordingConnector(dialed.clone()));
        let stop = CancellationToken::new();
        let local = mux::local(connector.clone(), stop.clone()).unwrap();
        let (peers, _) = Peers::new("local".into(), connector, stop.clone());
        let (port, _listeners) = serve(
            Router {
                catalog: catalog.clone(),
                local,
                peers,
            },
            0,
            stop.clone(),
        )
        .await
        .unwrap();
        catalog.set_proxy_status(port, None);

        for bad_host in [
            format!("evil.com@{hostname}:{port}"),
            "evil.com@foo.localhost:27690".to_owned(),
        ] {
            let mut socket =
                tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
                    .await
                    .unwrap();
            socket
                .write_all(
                    format!("GET / HTTP/1.1\r\nHost: {bad_host}\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).await.unwrap();
            assert!(
                reply.starts_with("HTTP/1.1 502"),
                "expected 502 for Host {bad_host:?}, got: {reply:?}"
            );
        }
        assert!(
            !dialed.load(Ordering::SeqCst),
            "rejected userinfo Host must never dial upstream"
        );
        stop.cancel();
    }

    #[tokio::test]
    async fn nested_connect_self_tunneling_is_blocked_without_exhausting_tunnels() {
        struct OkConnector;
        #[async_trait::async_trait]
        impl Connector for OkConnector {
            async fn connect(&self, _service: &str) -> anyhow::Result<BoxIo> {
                let (client, mut server) = tokio::io::duplex(4096);
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = server.read(&mut buf).await;
                    let _ = server
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                        .await;
                    let _ = server.shutdown().await;
                });
                Ok(Box::new(client))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let catalog = Catalog::open(
            temp.path().join("names.json"),
            "local".into(),
            "Laptop".into(),
        )
        .unwrap();
        catalog
            .replace_local(vec![(
                "/work/foo".into(),
                Listener {
                    pid: 1,
                    parent: 1,
                    cwd: "/work/foo".into(),
                    args: vec!["node".into(), "vite".into()],
                    started_at: 1,
                    address: ([127, 0, 0, 1], 4000).into(),
                    zeron_owned: true,
                    origin: Some("chat:chat".into()),
                    chat_id: Some("chat".into()),
                    signing_in: false,
                    test_run: false,
                },
            )])
            .unwrap();
        let hostname = catalog.snapshot().services[0].hostname.clone();
        let connector: Arc<dyn Connector> = Arc::new(OkConnector);
        let stop = CancellationToken::new();
        let local = mux::local(connector.clone(), stop.clone()).unwrap();
        let (peers, _) = Peers::new("local".into(), connector, stop.clone());
        let (port, _listeners) = serve(
            Router {
                catalog: catalog.clone(),
                local,
                peers,
            },
            0,
            stop.clone(),
        )
        .await
        .unwrap();
        catalog.set_proxy_status(port, None);

        // Open outer CONNECT tunnel, then attempt a nested recursive CONNECT inside it.
        let mut tunnel = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        tunnel
            .write_all(
                format!("CONNECT {hostname}:{port} HTTP/1.1\r\nHost: {hostname}:{port}\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut hdr = Vec::new();
        while !hdr.ends_with(b"\r\n\r\n") {
            hdr.push(tunnel.read_u8().await.unwrap());
        }
        assert!(hdr.starts_with(b"HTTP/1.1 200"));

        // Nested CONNECT MUST be rejected with 502 (blocking recursive self-tunneling loop).
        tunnel
            .write_all(
                format!(
                    "CONNECT {hostname}:{port} HTTP/1.1\r\nHost: {hostname}:{port}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut nested_reply = String::new();
        tunnel.read_to_string(&mut nested_reply).await.unwrap();
        assert!(
            nested_reply.starts_with("HTTP/1.1 502"),
            "nested CONNECT must be rejected with 502, got: {nested_reply:?}"
        );
        assert!(
            nested_reply.contains("nested preview CONNECT is not allowed"),
            "{nested_reply:?}"
        );
        drop(tunnel);

        // A legitimate CONNECT + HTTP GET still works normally.
        let mut good = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        good.write_all(
            format!("CONNECT {hostname}:{port} HTTP/1.1\r\nHost: {hostname}:{port}\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
        let mut good_hdr = Vec::new();
        while !good_hdr.ends_with(b"\r\n\r\n") {
            good_hdr.push(good.read_u8().await.unwrap());
        }
        assert!(good_hdr.starts_with(b"HTTP/1.1 200"));
        good.write_all(
            format!("GET / HTTP/1.1\r\nHost: {hostname}:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
        let mut body = String::new();
        good.read_to_string(&mut body).await.unwrap();
        assert!(body.starts_with("HTTP/1.1 200") && body.ends_with("ok"), "{body:?}");
        stop.cancel();
    }
}
