use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{CONNECTION, CONTENT_LENGTH};
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Serialize;
use tokio::net::TcpListener;
use tracing::{error, info};

use crate::auth::{SIG_HEADER, TS_HEADER, verify_auth_headers, verify_body_signature};
use crate::error::{HostError, HostResult};
use crate::manager::SandboxManager;
use crate::model::{CreateSandboxRequest, ResumeSandboxRequest};

pub const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct ServerTimeouts {
    pub header_read: Duration,
    pub body_read: Duration,
    pub request_handle: Duration,
}

impl Default for ServerTimeouts {
    fn default() -> Self {
        Self {
            header_read: Duration::from_secs(10),
            body_read: Duration::from_secs(15),
            request_handle: Duration::from_secs(60),
        }
    }
}

pub async fn serve(manager: Arc<SandboxManager>) -> anyhow::Result<()> {
    let bind = manager.config().bind;
    let listener = TcpListener::bind(bind).await?;
    let local_addr = listener.local_addr()?;
    info!(addr = %local_addr, host_id = %manager.config().host_id, "cielon-microvm-host listening");

    serve_with_listener(listener, manager).await
}

pub async fn serve_with_listener(
    listener: TcpListener,
    manager: Arc<SandboxManager>,
) -> anyhow::Result<()> {
    serve_with_listener_and_timeouts(listener, manager, ServerTimeouts::default()).await
}

pub async fn serve_with_listener_and_timeouts(
    listener: TcpListener,
    manager: Arc<SandboxManager>,
    timeouts: ServerTimeouts,
) -> anyhow::Result<()> {
    loop {
        let (stream, peer) = listener.accept().await?;
        let io = TokioIo::new(stream);
        let mgr = Arc::clone(&manager);
        tokio::spawn(async move {
            let svc = service_fn(move |req| {
                let mgr = Arc::clone(&mgr);
                async move {
                    Ok::<_, Infallible>(handle_request_with_timeouts(mgr, req, timeouts).await)
                }
            });
            // Start the header deadline before reading even the protocol prefix.
            let mut builder = hyper::server::conn::http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                .header_read_timeout(timeouts.header_read);
            if let Err(e) = builder.serve_connection(io, svc).await {
                error!(peer = %peer, error = %e, "HTTP connection error");
            }
        });
    }
}

pub async fn spawn_test_server(
    manager: Arc<SandboxManager>,
) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    spawn_test_server_with_timeouts(manager, ServerTimeouts::default()).await
}

pub async fn spawn_test_server_with_timeouts(
    manager: Arc<SandboxManager>,
    timeouts: ServerTimeouts,
) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = serve_with_listener_and_timeouts(listener, manager, timeouts).await;
    });
    Ok((addr, handle))
}

pub async fn handle_request(
    manager: Arc<SandboxManager>,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    handle_request_with_timeouts(manager, req, ServerTimeouts::default()).await
}

pub async fn handle_request_with_timeouts(
    manager: Arc<SandboxManager>,
    req: Request<Incoming>,
    timeouts: ServerTimeouts,
) -> Response<Full<Bytes>> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| path.clone());
    let query = req.uri().query().map(str::to_string);

    // Unauthenticated lightweight liveness endpoint (no secrets or sandbox IDs).
    if method == Method::GET && path == "/healthz" {
        return json_response(StatusCode::OK, &manager.health());
    }

    let ts_header = req
        .headers()
        .get(TS_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let sig_header = req
        .headers()
        .get(SIG_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let declared_content_length = req
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    let now_ms = manager.now_ms();

    // 1. Validate auth headers and timestamp window BEFORE reading a single byte of body.
    let parsed_auth = match verify_auth_headers(
        &manager.config().auth_secret,
        ts_header.as_deref(),
        sig_header.as_deref(),
        now_ms,
    ) {
        Ok(parsed) => parsed,
        Err(e) => return error_response_close(e),
    };

    // 2. Reject declared bodies larger than MAX_BODY_BYTES before buffering anything.
    if let Some(len) = declared_content_length
        && len > MAX_BODY_BYTES as u64
    {
        return error_response_close(HostError::payload_too_large(
            "body_too_large",
            format!("Request body exceeds {} byte limit", MAX_BODY_BYTES),
        ));
    }

    // 3. Stream request body incrementally with a hard byte cap and read timeout.
    let body = match read_body_limited(req.into_body(), MAX_BODY_BYTES, timeouts.body_read).await {
        Ok(b) => b,
        Err(e) => return error_response_close(e),
    };

    // 4. Complete constant-time HMAC signature verification over the bounded body.
    if let Err(e) = verify_body_signature(
        &manager.config().auth_secret,
        &parsed_auth,
        method.as_str(),
        &path_and_query,
        &body,
    ) {
        return error_response(e);
    }

    // 5. Reject replayed signatures on mutating requests within the ±120s window.
    if is_mutating_method(&method)
        && let Err(e) = manager.replay_cache().check_and_record(
            parsed_auth.sig_bytes,
            parsed_auth.ts_ms,
            manager.now_ms(),
        )
    {
        return error_response(e);
    }

    // Once authenticated, let the operation finish or roll back even if its
    // HTTP client disconnects or exceeds the response deadline.
    let operation =
        tokio::spawn(
            async move { dispatch(&manager, method, &path, query.as_deref(), &body).await },
        );
    match tokio::time::timeout(timeouts.request_handle, operation).await {
        Ok(Ok(Ok(resp))) => resp,
        Ok(Ok(Err(e))) => error_response(e),
        Ok(Err(_)) => error_response(HostError::internal(
            "request_failed",
            "Request task failed",
            true,
        )),
        Err(_) => error_response(HostError::timeout(
            "request_timeout",
            "Request handling timed out",
        )),
    }
}

fn is_mutating_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

async fn dispatch(
    manager: &SandboxManager,
    method: Method,
    path: &str,
    query: Option<&str>,
    body: &[u8],
) -> HostResult<Response<Full<Bytes>>> {
    if method == Method::GET && path == "/v1/host" {
        return Ok(json_response(StatusCode::OK, &manager.host_status()?));
    }

    if path == "/v1/sandboxes" {
        return match method {
            Method::GET => Ok(json_response(StatusCode::OK, &manager.list().await?)),
            Method::POST => {
                let req: CreateSandboxRequest = parse_json(body)?;
                let (reply, created) = manager.create(req).await?;
                let status = if created {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                };
                Ok(json_response(status, &reply))
            }
            _ => Err(HostError::bad_request(
                "method_not_allowed",
                "Unsupported HTTP method",
            )),
        };
    }

    if let Some(rest) = path.strip_prefix("/v1/sandboxes/") {
        let mut parts = rest.split('/');
        let Some(sandbox_id) = parts.next().filter(|s| !s.is_empty()) else {
            return Err(HostError::bad_request("missing_id", "Missing sandbox id"));
        };
        let sub = parts.next();
        if parts.next().is_some() {
            return Err(HostError::not_found(path));
        }

        return match (method, sub) {
            (Method::GET, None) => Ok(json_response(
                StatusCode::OK,
                &manager.get(sandbox_id).await?,
            )),
            (Method::DELETE, None) => Ok(json_response(
                StatusCode::OK,
                &manager.delete(sandbox_id).await?,
            )),
            (Method::POST, Some("suspend")) => Ok(json_response(
                StatusCode::OK,
                &manager.suspend(sandbox_id).await?,
            )),
            (Method::POST, Some("stop")) => Ok(json_response(
                StatusCode::OK,
                &manager.stop(sandbox_id).await?,
            )),
            (Method::POST, Some("resume")) => {
                let req: ResumeSandboxRequest = if body.is_empty() {
                    ResumeSandboxRequest::default()
                } else {
                    parse_json(body)?
                };
                Ok(json_response(
                    StatusCode::OK,
                    &manager.resume(sandbox_id, req).await?,
                ))
            }
            (Method::POST, Some("reset")) => Ok(json_response(
                StatusCode::OK,
                &manager.reset(sandbox_id).await?,
            )),
            (Method::POST, Some("clear-bootstrap")) => Ok(json_response(
                StatusCode::OK,
                &manager.clear_bootstrap(sandbox_id).await?,
            )),
            (Method::GET, Some("usage")) => {
                let (since, until) = parse_usage_query(query, manager.now_ms())?;
                Ok(json_response(
                    StatusCode::OK,
                    &manager.usage(sandbox_id, since, until).await?,
                ))
            }
            _ => Err(HostError::not_found(path)),
        };
    }

    Err(HostError::not_found(path))
}

fn parse_usage_query(query: Option<&str>, now_ms: i64) -> HostResult<(i64, i64)> {
    let mut since: Option<i64> = None;
    let mut until: Option<i64> = None;
    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k {
                    "since" => {
                        since = Some(v.parse::<i64>().map_err(|_| {
                            HostError::bad_request("invalid_query", "Invalid 'since' timestamp")
                        })?);
                    }
                    "until" => {
                        until = Some(v.parse::<i64>().map_err(|_| {
                            HostError::bad_request("invalid_query", "Invalid 'until' timestamp")
                        })?);
                    }
                    _ => {}
                }
            }
        }
    }
    Ok((since.unwrap_or(0), until.unwrap_or(now_ms)))
}

async fn read_body_limited(
    mut body: Incoming,
    max_bytes: usize,
    timeout: Duration,
) -> HostResult<Bytes> {
    let read_fut = async {
        let mut buf = Vec::new();
        while let Some(frame_res) = body.frame().await {
            let frame = frame_res.map_err(|e| {
                HostError::bad_request(
                    "body_read_error",
                    format!("Failed reading request body: {e}"),
                )
            })?;
            if let Some(data) = frame.data_ref() {
                if buf.len().saturating_add(data.len()) > max_bytes {
                    return Err(HostError::payload_too_large(
                        "body_too_large",
                        format!("Request body exceeds {max_bytes} byte limit"),
                    ));
                }
                // Vec's default geometric growth can overshoot the body limit
                // when a frame is not a power of two.
                let needed = buf.len() + data.len();
                if needed > buf.capacity() {
                    let capacity = needed.next_power_of_two().min(max_bytes);
                    buf.reserve_exact(capacity - buf.len());
                }
                buf.extend_from_slice(data);
            }
        }
        Ok(Bytes::from(buf))
    };
    match tokio::time::timeout(timeout, read_fut).await {
        Ok(res) => res,
        Err(_) => Err(HostError::timeout(
            "body_read_timeout",
            "Timed out reading HTTP request body",
        )),
    }
}

fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> HostResult<T> {
    serde_json::from_slice(body).map_err(|e| {
        HostError::bad_request("invalid_json", format!("Invalid JSON request body: {e}"))
    })
}

fn json_response<T: Serialize>(status: StatusCode, value: &T) -> Response<Full<Bytes>> {
    let payload = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(payload)))
        .expect("valid HTTP response")
}

fn error_response(err: HostError) -> Response<Full<Bytes>> {
    json_response(err.status_code(), &err.body())
}

fn error_response_close(err: HostError) -> Response<Full<Bytes>> {
    let payload = serde_json::to_vec(&err.body()).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(err.status_code())
        .header("content-type", "application/json")
        .header(CONNECTION, "close")
        .body(Full::new(Bytes::from(payload)))
        .expect("valid HTTP response")
}
