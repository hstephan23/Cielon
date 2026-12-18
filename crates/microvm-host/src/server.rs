use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use serde::Serialize;
use tokio::net::TcpListener;
use tracing::{error, info};

use crate::auth::{SIG_HEADER, TS_HEADER, verify_request};
use crate::error::{HostError, HostResult};
use crate::manager::SandboxManager;
use crate::model::{CreateSandboxRequest, ResumeSandboxRequest};

const MAX_BODY_BYTES: usize = 1024 * 1024;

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
    loop {
        let (stream, peer) = listener.accept().await?;
        let io = TokioIo::new(stream);
        let mgr = Arc::clone(&manager);
        tokio::spawn(async move {
            let svc = service_fn(move |req| {
                let mgr = Arc::clone(&mgr);
                async move { Ok::<_, Infallible>(handle_request(mgr, req).await) }
            });
            if let Err(e) = AutoBuilder::new(hyper_util::rt::TokioExecutor::new())
                .serve_connection(io, svc)
                .await
            {
                error!(peer = %peer, error = %e, "HTTP connection error");
            }
        });
    }
}

pub async fn spawn_test_server(
    manager: Arc<SandboxManager>,
) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = serve_with_listener(listener, manager).await;
    });
    Ok((addr, handle))
}

pub async fn handle_request(
    manager: Arc<SandboxManager>,
    req: Request<Incoming>,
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

    let body = match read_body(req.into_body()).await {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };

    if let Err(e) = verify_request(
        &manager.config().auth_secret,
        ts_header.as_deref(),
        sig_header.as_deref(),
        manager.now_ms(),
        method.as_str(),
        &path_and_query,
        &body,
    ) {
        return error_response(e);
    }

    match dispatch(&manager, method, &path, query.as_deref(), &body).await {
        Ok(resp) => resp,
        Err(e) => error_response(e),
    }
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
            (Method::GET, None) => Ok(json_response(StatusCode::OK, &manager.get(sandbox_id).await?)),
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

async fn read_body(body: Incoming) -> HostResult<Bytes> {
    let collected = body.collect().await.map_err(|e| {
        HostError::bad_request("body_read_error", format!("Failed reading request body: {e}"))
    })?;
    let bytes = collected.to_bytes();
    if bytes.len() > MAX_BODY_BYTES {
        return Err(HostError::bad_request(
            "body_too_large",
            "Request body exceeds 1 MiB limit",
        ));
    }
    Ok(bytes)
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
