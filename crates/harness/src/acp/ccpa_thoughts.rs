use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc, watch};
use tokio_util::sync::CancellationToken;
use zeron_proto::ApiUsage;

const PROD_CCPA_ENDPOINT: &str = "https://cloudcode-pa.googleapis.com";
const DAILY_CCPA_ENDPOINT: &str = "https://daily-cloudcode-pa.googleapis.com";
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const MAX_USAGE_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const CLIENT_READ_TIMEOUT: Duration = Duration::from_secs(30);
const UPSTREAM_READ_TIMEOUT: Duration = Duration::from_secs(300);
const LOAD_CODE_ASSIST_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const CCPA_BASE_URL_ENV: &str = "AGY_ACP_CCPA_BASE_URL";
pub(crate) const CLOUD_CODE_URL_ENV: &str = "CLOUD_CODE_URL";
const DISABLE_PROXY_ENV: &str = "ZERON_ANTIGRAVITY_THOUGHTS_PROXY";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsageReport {
    pub model: String,
    pub usage: ApiUsage,
    pub session_id: Option<String>,
    /// True for non-agent auxiliary requests (e.g. Antigravity `checkpoint`
    /// title/summary generation) that belong to the root chat, not a subagent.
    pub is_auxiliary: bool,
}

pub(crate) struct ThoughtsProxy {
    base_url: String,
    shutdown: CancellationToken,
    activity: watch::Receiver<u64>,
    usage_rx: Option<mpsc::UnboundedReceiver<UsageReport>>,
}

impl ThoughtsProxy {
    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(crate) fn subscribe_activity(&self) -> watch::Receiver<u64> {
        self.activity.clone()
    }

    pub(crate) fn take_usage_rx(&mut self) -> Option<mpsc::UnboundedReceiver<UsageReport>> {
        self.usage_rx.take()
    }

    pub(crate) async fn start(
        run_env: &BTreeMap<String, String>,
    ) -> std::io::Result<Option<Self>> {
        if is_disabled(run_env) {
            return Ok(None);
        }
        let fixed_upstream = configured_upstream(run_env);
        Self::start_with_upstream(fixed_upstream).await.map(Some)
    }

    pub(crate) async fn start_with_upstream(
        fixed_upstream: Option<String>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr: SocketAddr = listener.local_addr()?;
        let base_url = format!("http://{addr}");
        let shutdown = CancellationToken::new();
        let (activity_tx, activity_rx) = watch::channel(0u64);
        let (usage_tx, usage_rx) = mpsc::unbounded_channel();
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(UPSTREAM_READ_TIMEOUT)
            .build()
            .map_err(std::io::Error::other)?;
        let state = Arc::new(ProxyState {
            client,
            fixed_upstream: fixed_upstream.map(|u| u.trim_end_matches('/').to_owned()),
            resolved_upstream: Mutex::new(None),
            skip_models: Mutex::new(HashSet::new()),
            activity: activity_tx,
            usage: usage_tx,
        });
        let cancel = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            break;
                        };
                        let state = state.clone();
                        let conn_cancel = cancel.clone();
                        tokio::spawn(async move {
                            tokio::select! {
                                _ = conn_cancel.cancelled() => {}
                                res = handle_connection(stream, state) => {
                                    if let Err(err) = res {
                                        tracing::debug!(
                                            target: "zeron_harness::acp::ccpa_thoughts",
                                            %err,
                                            "CCPA thoughts proxy connection ended with error"
                                        );
                                    }
                                }
                            }
                        });
                    }
                }
            }
        });
        Ok(Self {
            base_url,
            shutdown,
            activity: activity_rx,
            usage_rx: Some(usage_rx),
        })
    }
}

impl Drop for ThoughtsProxy {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

struct ProxyState {
    client: reqwest::Client,
    fixed_upstream: Option<String>,
    resolved_upstream: Mutex<Option<String>>,
    skip_models: Mutex<HashSet<String>>,
    activity: watch::Sender<u64>,
    usage: mpsc::UnboundedSender<UsageReport>,
}

impl ProxyState {
    fn note_activity(&self) {
        self.activity.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn note_usage(&self, report: UsageReport) {
        let _ = self.usage.send(report);
    }
}

fn is_disabled(run_env: &BTreeMap<String, String>) -> bool {
    let val = run_env
        .get(DISABLE_PROXY_ENV)
        .cloned()
        .or_else(|| std::env::var(DISABLE_PROXY_ENV).ok());
    matches!(
        val.as_deref().map(str::trim),
        Some("0" | "false" | "FALSE" | "off" | "OFF")
    )
}

fn configured_upstream(run_env: &BTreeMap<String, String>) -> Option<String> {
    [CLOUD_CODE_URL_ENV, CCPA_BASE_URL_ENV]
        .into_iter()
        .find_map(|key| {
            run_env
                .get(key)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            [CLOUD_CODE_URL_ENV, CCPA_BASE_URL_ENV]
                .into_iter()
                .find_map(|key| {
                    std::env::var(key)
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                })
        })
}

struct ParsedRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
    too_large_msg: &'static str,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let limit = max_bytes.saturating_add(1) as u64;
    let n = reader.take(limit).read_until(b'\n', &mut buf).await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            too_large_msg,
        ));
    }
    let line = String::from_utf8(buf).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid UTF-8 in HTTP framing")
    })?;
    Ok(Some(line))
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<ParsedRequest>> {
    let mut reader = BufReader::new(stream);
    let mut remaining = MAX_HEADER_BYTES;
    let Some(request_line) =
        read_bounded_line(&mut reader, remaining, "HTTP headers too large").await?
    else {
        return Ok(None);
    };
    remaining = remaining.saturating_sub(request_line.len());
    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split_whitespace();
    let Some(method) = parts.next() else {
        return Ok(None);
    };
    let Some(target) = parts.next() else {
        return Ok(None);
    };
    let method = method.to_owned();
    let target = target.to_owned();

    let mut headers = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    loop {
        let Some(line) = read_bounded_line(&mut reader, remaining, "HTTP headers too large").await?
        else {
            break;
        };
        remaining = remaining.saturating_sub(line.len());
        let line_trimmed = line.trim_end_matches(['\r', '\n']);
        if line_trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = line_trimmed.split_once(':') {
            let name = name.trim().to_owned();
            let value = value.trim().to_owned();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.parse::<usize>().ok();
            } else if name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
            {
                is_chunked = true;
            }
            headers.push((name, value));
        }
    }

    let body = if is_chunked {
        read_chunked_body(&mut reader).await?
    } else if let Some(len) = content_length {
        if len > MAX_BODY_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP body too large",
            ));
        }
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf).await?;
        buf
    } else {
        Vec::new()
    };

    Ok(Some(ParsedRequest {
        method,
        target,
        headers,
        body,
    }))
}

async fn read_chunked_body<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut remaining_budget = MAX_BODY_BYTES;
    loop {
        let line_cap = remaining_budget.min(MAX_HEADER_BYTES);
        let Some(size_line) =
            read_bounded_line(reader, line_cap, "HTTP body too large").await?
        else {
            break;
        };
        remaining_budget = remaining_budget.saturating_sub(size_line.len());
        let size_hex = size_line
            .trim()
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_hex, 16).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid chunk size")
        })?;
        if size == 0 {
            let mut trailer_budget = remaining_budget.min(MAX_HEADER_BYTES);
            loop {
                let Some(trailer) =
                    read_bounded_line(reader, trailer_budget, "HTTP body too large").await?
                else {
                    break;
                };
                trailer_budget = trailer_budget.saturating_sub(trailer.len());
                if trailer.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            break;
        }
        let frame_bytes = size.checked_add(2).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "HTTP body too large")
        })?;
        if frame_bytes > remaining_budget {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP body too large",
            ));
        }
        remaining_budget -= frame_bytes;
        let next_len = out.len().checked_add(size).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "HTTP body too large")
        })?;
        let start = out.len();
        out.resize(next_len, 0);
        reader.read_exact(&mut out[start..]).await?;
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).await?;
    }
    Ok(out)
}

async fn resolve_upstream(state: &ProxyState, headers: &[(String, String)]) -> String {
    if let Some(fixed) = &state.fixed_upstream {
        return fixed.clone();
    }
    if let Some(url) = state.resolved_upstream.lock().await.as_ref() {
        return url.clone();
    }
    let auth = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.as_str());
    let Some(auth) = auth else {
        return DAILY_CCPA_ENDPOINT.to_owned();
    };
    let ua = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        .map(|(_, v)| v.as_str());

    let mut req = state
        .client
        .post(format!("{PROD_CCPA_ENDPOINT}/v1internal:loadCodeAssist"))
        .timeout(LOAD_CODE_ASSIST_TIMEOUT)
        .header("authorization", auth)
        .header("content-type", "application/json")
        .body(r#"{"metadata":{"ideType":"ANTIGRAVITY"}}"#);
    if let Some(ua) = ua {
        req = req.header("user-agent", ua);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(json) = resp.json::<Value>().await {
                let resolved = endpoint_from_load_code_assist(&json).to_owned();
                tracing::debug!(
                    target: "zeron_harness::acp::ccpa_thoughts",
                    endpoint = %resolved,
                    "resolved CCPA upstream endpoint from loadCodeAssist"
                );
                *state.resolved_upstream.lock().await = Some(resolved.clone());
                return resolved;
            }
        }
        Ok(resp) => {
            tracing::debug!(
                target: "zeron_harness::acp::ccpa_thoughts",
                status = %resp.status(),
                "loadCodeAssist returned non-2xx; defaulting to daily CCPA endpoint"
            );
        }
        Err(err) => {
            tracing::debug!(
                target: "zeron_harness::acp::ccpa_thoughts",
                %err,
                "loadCodeAssist failed; defaulting to daily CCPA endpoint"
            );
        }
    }
    DAILY_CCPA_ENDPOINT.to_owned()
}

fn endpoint_from_load_code_assist(load_response: &Value) -> &'static str {
    let uses_gcp_tos = load_response
        .get("paidTier")
        .and_then(|t| t.get("usesGcpTos"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if uses_gcp_tos {
        PROD_CCPA_ENDPOINT
    } else {
        DAILY_CCPA_ENDPOINT
    }
}

fn is_generate_content_path(target: &str) -> bool {
    let path = target.split('?').next().unwrap_or(target);
    path.ends_with(":streamGenerateContent") || path.ends_with(":generateContent")
}

#[derive(Default)]
struct RequestMeta {
    model: Option<String>,
    session_id: Option<String>,
    is_auxiliary: bool,
}

fn is_numeric_session_hash(raw: &str) -> bool {
    raw.parse::<i64>().is_ok()
}

fn session_id_from_request_id(request_id: &str) -> Option<&str> {
    // Antigravity formats agent/subagent requestIds as:
    //   `agent/<conversation_uuid>/<timestamp_ms>/<trajectory_uuid>/<step>`
    // whereas auxiliary calls use two-part IDs such as `checkpoint/<uuid>`.
    let mut parts = request_id.split('/');
    let prefix = parts.next()?;
    let conv_id = parts.next()?.trim();
    let _third = parts.next()?;
    if prefix.eq_ignore_ascii_case("checkpoint") || conv_id.is_empty() {
        return None;
    }
    Some(conv_id)
}

fn extract_request_meta(body: &[u8]) -> RequestMeta {
    let Ok(root) = serde_json::from_slice::<Value>(body) else {
        return RequestMeta::default();
    };
    let model = root
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let request_type = root
        .get("requestType")
        .or_else(|| root.get("request_type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let request_id = root
        .get("requestId")
        .or_else(|| root.get("request_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let is_checkpoint = request_type.is_some_and(|t| t.eq_ignore_ascii_case("checkpoint"))
        || request_id.is_some_and(|id| id.starts_with("checkpoint/"));
    if is_checkpoint {
        return RequestMeta {
            model,
            session_id: None,
            is_auxiliary: true,
        };
    }

    let session_id = request_id
        .and_then(session_id_from_request_id)
        .or_else(|| {
            root.get("user_prompt_id")
                .or_else(|| root.get("userPromptId"))
                .and_then(Value::as_str)
                .map(|raw| raw.split_once("########").map_or(raw, |(id, _)| id))
        })
        .or_else(|| {
            root.get("session_id")
                .or_else(|| root.get("sessionId"))
                .or_else(|| root.get("conversation_id"))
                .or_else(|| root.get("conversationId"))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            root.pointer("/request/session_id")
                .or_else(|| root.pointer("/request/sessionId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !is_numeric_session_hash(s))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let is_auxiliary = session_id.is_none()
        && request_type.is_some_and(|t| {
            !t.eq_ignore_ascii_case("agent") && !t.eq_ignore_ascii_case("subagent")
        });

    RequestMeta {
        model,
        session_id,
        is_auxiliary,
    }
}

fn extract_usage_from_value(value: &Value) -> Option<(Option<String>, ApiUsage)> {
    let inner = value.get("response").unwrap_or(value);
    let meta = inner
        .get("usageMetadata")
        .or_else(|| inner.get("usage_metadata"))?;
    let count = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| meta.get(*k))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let prompt = count(&["promptTokenCount", "prompt_token_count"])
        .saturating_add(count(&["toolUsePromptTokenCount", "tool_use_prompt_token_count"]));
    let cache_read =
        count(&["cachedContentTokenCount", "cached_content_token_count"]).min(prompt);
    let cache_write = count(&[
        "cacheCreationTokenCount",
        "cache_creation_token_count",
        "cacheCreationInputTokens",
    ])
    .min(prompt - cache_read);
    let candidates = count(&["candidatesTokenCount", "candidates_token_count"]);
    let thoughts = count(&["thoughtsTokenCount", "thoughts_token_count"]);
    let total = ["totalTokenCount", "total_token_count"]
        .iter()
        .find_map(|k| meta.get(*k))
        .and_then(Value::as_u64);
    let output = match total {
        Some(t) if t > 0 && prompt.saturating_add(candidates) >= t => candidates,
        Some(t) if t > 0 => candidates
            .saturating_add(thoughts)
            .min(t.saturating_sub(prompt)),
        _ => candidates.saturating_add(thoughts),
    };
    let usage = ApiUsage {
        input: prompt - cache_read - cache_write,
        cache_read,
        cache_write,
        output,
        ..Default::default()
    };
    if usage.tokens() == 0 {
        return None;
    }
    let model = inner
        .get("modelVersion")
        .or_else(|| inner.get("model_version"))
        .or_else(|| value.get("modelVersion"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some((model, usage))
}

struct UsageAccumulator {
    sse: bool,
    line_buf: Vec<u8>,
    line_overflow: bool,
    body_buf: Vec<u8>,
    body_overflow: bool,
    latest: Option<(Option<String>, ApiUsage)>,
}

impl UsageAccumulator {
    fn new(sse: bool) -> Self {
        Self {
            sse,
            line_buf: Vec::new(),
            line_overflow: false,
            body_buf: Vec::new(),
            body_overflow: false,
            latest: None,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if self.sse {
            for &b in chunk {
                if b == b'\n' {
                    if !self.line_overflow {
                        self.process_sse_line();
                    }
                    self.line_buf.clear();
                    self.line_overflow = false;
                } else if !self.line_overflow {
                    if self.line_buf.len() < MAX_USAGE_BUFFER_BYTES {
                        self.line_buf.push(b);
                    } else {
                        self.line_buf.clear();
                        self.line_overflow = true;
                    }
                }
            }
        } else if !self.body_overflow {
            if self.body_buf.len().saturating_add(chunk.len()) <= MAX_USAGE_BUFFER_BYTES {
                self.body_buf.extend_from_slice(chunk);
            } else {
                self.body_buf.clear();
                self.body_overflow = true;
            }
        }
    }

    fn process_sse_line(&mut self) {
        let Ok(line) = std::str::from_utf8(&self.line_buf) else {
            return;
        };
        let trimmed = line.trim();
        let Some(payload) = trimmed.strip_prefix("data:") else {
            return;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            return;
        }
        if let Ok(val) = serde_json::from_str::<Value>(payload)
            && let Some(found) = extract_usage_from_value(&val)
        {
            self.latest = Some(found);
        }
    }

    fn finish(mut self, meta: RequestMeta) -> Option<UsageReport> {
        if self.sse {
            if !self.line_overflow && !self.line_buf.is_empty() {
                self.process_sse_line();
            }
        } else if !self.body_overflow && !self.body_buf.is_empty() {
            if let Ok(val) = serde_json::from_slice::<Value>(&self.body_buf) {
                if let Some(items) = val.as_array() {
                    for item in items {
                        if let Some(found) = extract_usage_from_value(item) {
                            self.latest = Some(found);
                        }
                    }
                } else if let Some(found) = extract_usage_from_value(&val) {
                    self.latest = Some(found);
                }
            }
        }
        let (resp_model, raw_usage) = self.latest?;
        let model = meta.model.or(resp_model).unwrap_or_default();
        let usage = crate::api_usage::estimate(&model, raw_usage);
        Some(UsageReport {
            model,
            usage,
            session_id: meta.session_id,
            is_auxiliary: meta.is_auxiliary,
        })
    }
}

fn maybe_inject_include_thoughts(
    body: &[u8],
    skip_models: &HashSet<String>,
) -> Option<(Vec<u8>, Option<String>)> {
    let mut root: Value = serde_json::from_slice(body).ok()?;
    let model = root
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(m) = model.as_deref()
        && skip_models.contains(m)
    {
        return None;
    }
    let request = root.get_mut("request")?.as_object_mut()?;
    let gen_cfg = request
        .entry("generationConfig")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()?;
    let thinking_cfg = gen_cfg
        .entry("thinkingConfig")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()?;
    if thinking_cfg.contains_key("includeThoughts")
        || thinking_cfg.contains_key("include_thoughts")
    {
        return None;
    }
    thinking_cfg.insert("includeThoughts".to_owned(), Value::Bool(true));
    let encoded = serde_json::to_vec(&root).ok()?;
    Some((encoded, model))
}

fn is_hop_by_hop_request_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("host")
        || name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("content-length")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-connection")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("upgrade")
        || name.eq_ignore_ascii_case("accept-encoding")
}

fn is_hop_by_hop_response_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("content-length")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("content-encoding")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-connection")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("upgrade")
}

fn looks_like_thinking_rejection(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body).to_ascii_lowercase();
    text.contains("thinking") || text.contains("include_thoughts") || text.contains("includethoughts")
}

async fn send_upstream(
    client: &reqwest::Client,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Vec<u8>,
) -> Result<reqwest::Response, reqwest::Error> {
    let parsed_method =
        reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::POST);
    let mut req = client.request(parsed_method, url);
    for (name, value) in headers {
        if !is_hop_by_hop_request_header(name) {
            req = req.header(name.as_str(), value.as_str());
        }
    }
    if !body.is_empty() {
        req = req.body(body);
    }
    req.send().await
}

async fn write_error_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    body: &str,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.flush().await
}

async fn write_buffered_response(
    stream: &mut TcpStream,
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = status.canonical_reason().unwrap_or("OK");
    let mut head = format!("HTTP/1.1 {} {}\r\n", status.as_u16(), reason);
    for (name, value) in headers {
        let name_str = name.as_str();
        if is_hop_by_hop_response_header(name_str) {
            continue;
        }
        if let Ok(val) = value.to_str() {
            head.push_str(name_str);
            head.push_str(": ");
            head.push_str(val);
            head.push_str("\r\n");
        }
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

async fn stream_chunked_response(
    stream: &mut TcpStream,
    mut resp: reqwest::Response,
    state: &ProxyState,
    meter: Option<(RequestMeta, bool)>,
) -> std::io::Result<()> {
    state.note_activity();
    let status = resp.status();
    let reason = status.canonical_reason().unwrap_or("OK");
    let mut head = format!("HTTP/1.1 {} {}\r\n", status.as_u16(), reason);
    let mut is_sse = false;
    for (name, value) in resp.headers() {
        let name_str = name.as_str();
        if name_str.eq_ignore_ascii_case("content-type")
            && value
                .to_str()
                .is_ok_and(|v| v.to_ascii_lowercase().contains("text/event-stream"))
        {
            is_sse = true;
        }
        if is_hop_by_hop_response_header(name_str) {
            continue;
        }
        if let Ok(val) = value.to_str() {
            head.push_str(name_str);
            head.push_str(": ");
            head.push_str(val);
            head.push_str("\r\n");
        }
    }
    head.push_str("Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.flush().await?;

    let mut accumulator = meter
        .filter(|_| status.is_success())
        .map(|(meta, target_sse)| (meta, UsageAccumulator::new(is_sse || target_sse)));

    while let Some(chunk) = resp.chunk().await.map_err(std::io::Error::other)? {
        if chunk.is_empty() {
            continue;
        }
        state.note_activity();
        if let Some((_, acc)) = accumulator.as_mut() {
            acc.push(&chunk);
        }
        let size_hdr = format!("{:x}\r\n", chunk.len());
        stream.write_all(size_hdr.as_bytes()).await?;
        stream.write_all(&chunk).await?;
        stream.write_all(b"\r\n").await?;
        stream.flush().await?;
    }
    // Deliver usage BEFORE writing the final HTTP chunk terminator so the
    // report is already queued in `usage_rx` before the client observes EOF
    // and emits its ACP `session/prompt` completion response.
    if let Some((meta, acc)) = accumulator
        && let Some(report) = acc.finish(meta)
    {
        state.note_usage(report);
    }
    stream.write_all(b"0\r\n\r\n").await?;
    stream.flush().await?;
    Ok(())
}

fn is_gzip_request(headers: &[(String, String)], body: &[u8]) -> bool {
    headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("content-encoding")
            && value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("gzip"))
    }) || body.starts_with(&[0x1f, 0x8b])
}

fn decompress_gzip_bounded(body: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut decoder = GzDecoder::new(body).take((limit as u64).saturating_add(1));
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).ok()?;
    (out.len() <= limit).then_some(out)
}

fn compress_gzip(body: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(body).ok()?;
    encoder.finish().ok()
}

fn normalize_request_target(target: &str) -> &str {
    if target.starts_with('/') {
        return target;
    }
    if let Some(after_scheme) = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("https://"))
    {
        if let Some(slash) = after_scheme.find('/') {
            return &after_scheme[slash..];
        }
    }
    "/"
}

async fn handle_connection(mut stream: TcpStream, state: Arc<ProxyState>) -> std::io::Result<()> {
    let req = match tokio::time::timeout(CLIENT_READ_TIMEOUT, read_http_request(&mut stream)).await
    {
        Ok(Ok(Some(req))) => req,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(err)) if err.to_string().contains("headers too large") => {
            return write_error_response(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                "HTTP headers too large",
            )
            .await;
        }
        Ok(Err(err)) if err.to_string().contains("body too large") => {
            return write_error_response(&mut stream, 413, "Payload Too Large", "Body too large")
                .await;
        }
        Ok(Err(err)) => return Err(err),
        Err(_) => {
            let _ = write_error_response(&mut stream, 408, "Request Timeout", "Read timed out")
                .await;
            return Ok(());
        }
    };
    state.note_activity();
    let upstream_base = resolve_upstream(&state, &req.headers).await;
    let target = normalize_request_target(&req.target);
    let url = format!("{upstream_base}{target}");

    let is_gen = req.method.eq_ignore_ascii_case("POST") && is_generate_content_path(target);
    let target_sse = target.contains("alt=sse");
    let req_is_gzip = is_gen && is_gzip_request(&req.headers, &req.body);
    let plain_body: Cow<'_, [u8]> = if req_is_gzip {
        decompress_gzip_bounded(&req.body, MAX_BODY_BYTES)
            .map(Cow::Owned)
            .unwrap_or(Cow::Borrowed(&req.body))
    } else {
        Cow::Borrowed(&req.body)
    };
    let request_meta = is_gen.then(|| extract_request_meta(&plain_body));

    let injected = if is_gen {
        let skip = state.skip_models.lock().await;
        maybe_inject_include_thoughts(&plain_body, &skip)
    } else {
        None
    };

    let (send_body, injected_model) = match injected {
        Some((modified, model)) if req_is_gzip => match compress_gzip(&modified) {
            Some(recompressed) => (recompressed, Some(model)),
            None => (req.body.clone(), None),
        },
        Some((modified, model)) => (modified, Some(model)),
        None => (req.body.clone(), None),
    };

    let resp = match send_upstream(&state.client, &req.method, &url, &req.headers, send_body).await
    {
        Ok(r) => r,
        Err(err) => {
            let msg = format!("upstream CCPA request failed: {err}");
            let _ = write_error_response(&mut stream, 502, "Bad Gateway", &msg).await;
            return Ok(());
        }
    };

    if injected_model.is_some() && resp.status() == reqwest::StatusCode::BAD_REQUEST {
        let status = resp.status();
        let headers = resp.headers().clone();
        let err_body = resp.bytes().await.unwrap_or_default();
        if looks_like_thinking_rejection(&err_body) {
            if let Some(Some(model)) = injected_model {
                tracing::debug!(
                    target: "zeron_harness::acp::ccpa_thoughts",
                    %model,
                    "upstream rejected includeThoughts; retrying without it and caching skip"
                );
                state.skip_models.lock().await.insert(model);
            }
            match send_upstream(&state.client, &req.method, &url, &req.headers, req.body).await {
                Ok(retry_resp) => {
                    return stream_chunked_response(
                        &mut stream,
                        retry_resp,
                        &state,
                        request_meta.map(|m| (m, target_sse)),
                    )
                    .await;
                }
                Err(err) => {
                    let msg = format!("upstream CCPA retry failed: {err}");
                    let _ = write_error_response(&mut stream, 502, "Bad Gateway", &msg).await;
                    return Ok(());
                }
            }
        }
        state.note_activity();
        return write_buffered_response(&mut stream, status, &headers, &err_body).await;
    }

    stream_chunked_response(
        &mut stream,
        resp,
        &state,
        request_meta.map(|m| (m, target_sse)),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn injects_include_thoughts_when_missing() {
        let body = serde_json::to_vec(&json!({
            "project": "p1",
            "model": "gemini-4-neon-high",
            "request": {
                "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
                "generationConfig": {"maxOutputTokens": 65535}
            }
        }))
        .unwrap();
        let (out, model) = maybe_inject_include_thoughts(&body, &HashSet::new()).unwrap();
        assert_eq!(model.as_deref(), Some("gemini-4-neon-high"));
        let parsed: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(parsed["request"]["generationConfig"]["maxOutputTokens"], 65535);
        assert_eq!(
            parsed["request"]["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );
    }

    #[test]
    fn preserves_existing_thinking_config_and_skips_when_already_set() {
        let with_budget = serde_json::to_vec(&json!({
            "model": "gemini-4-neon-high",
            "request": {
                "generationConfig": {
                    "thinkingConfig": {"thinkingBudget": 1024}
                }
            }
        }))
        .unwrap();
        let (out, _) = maybe_inject_include_thoughts(&with_budget, &HashSet::new()).unwrap();
        let parsed: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            parsed["request"]["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            1024
        );
        assert_eq!(
            parsed["request"]["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );

        let already_set = serde_json::to_vec(&json!({
            "model": "gemini-4-neon-high",
            "request": {
                "generationConfig": {
                    "thinkingConfig": {"includeThoughts": false}
                }
            }
        }))
        .unwrap();
        assert!(maybe_inject_include_thoughts(&already_set, &HashSet::new()).is_none());
    }

    #[test]
    fn skips_models_in_skip_set() {
        let body = serde_json::to_vec(&json!({
            "model": "non-thinking-model",
            "request": {"generationConfig": {}}
        }))
        .unwrap();
        let mut skip = HashSet::new();
        skip.insert("non-thinking-model".to_owned());
        assert!(maybe_inject_include_thoughts(&body, &skip).is_none());
    }

    #[test]
    fn endpoint_selection_matches_onboard_rules() {
        assert_eq!(
            endpoint_from_load_code_assist(&json!({})),
            DAILY_CCPA_ENDPOINT
        );
        assert_eq!(
            endpoint_from_load_code_assist(&json!({"paidTier": {"usesGcpTos": false}})),
            DAILY_CCPA_ENDPOINT
        );
        assert_eq!(
            endpoint_from_load_code_assist(&json!({"paidTier": {"usesGcpTos": true}})),
            PROD_CCPA_ENDPOINT
        );
    }

    #[tokio::test]
    async fn proxy_injects_and_streams_sse_and_retries_on_400() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = seen_bodies.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = upstream_listener.accept().await else {
                    break;
                };
                let seen = seen_clone.clone();
                tokio::spawn(async move {
                    let Some(req) = read_http_request(&mut sock).await.unwrap() else {
                        return;
                    };
                    let val: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                    let model = val
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let has_thoughts = val
                        .pointer("/request/generationConfig/thinkingConfig/includeThoughts")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    seen.lock().await.push(val);

                    if model == "rejects-thoughts" && has_thoughts {
                        let err = r#"{"error":{"message":"include_thoughts is not supported for this model"}}"#;
                        let resp = format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            err.len(),
                            err
                        );
                        sock.write_all(resp.as_bytes()).await.unwrap();
                    } else {
                        let sse = "data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"plan\"}]}}]}}\n\ndata: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"answer\"}]}}]}}\n\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        );
                        sock.write_all(resp.as_bytes()).await.unwrap();
                    }
                });
            }
        });

        let proxy = ThoughtsProxy::start_with_upstream(Some(format!("http://{upstream_addr}")))
            .await
            .unwrap();
        let client = reqwest::Client::new();

        let r1 = client
            .post(format!("{}/v1internal:streamGenerateContent?alt=sse", proxy.base_url()))
            .json(&json!({
                "project": "proj",
                "model": "gemini-4-neon-high",
                "request": {"generationConfig": {"maxOutputTokens": 65535}}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), 200);
        let text1 = r1.text().await.unwrap();
        assert!(text1.contains("\"thought\":true"));
        assert!(text1.contains("\"text\":\"answer\""));

        let r2 = client
            .post(format!("{}/v1internal:streamGenerateContent?alt=sse", proxy.base_url()))
            .json(&json!({
                "project": "proj",
                "model": "rejects-thoughts",
                "request": {"generationConfig": {"maxOutputTokens": 1024}}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), 200);

        let r3 = client
            .post(format!("{}/v1internal:streamGenerateContent?alt=sse", proxy.base_url()))
            .json(&json!({
                "project": "proj",
                "model": "rejects-thoughts",
                "request": {"generationConfig": {"maxOutputTokens": 1024}}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r3.status(), 200);

        let seen = seen_bodies.lock().await;
        assert_eq!(seen.len(), 4);
        assert_eq!(
            seen[0].pointer("/request/generationConfig/thinkingConfig/includeThoughts"),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            seen[1].pointer("/request/generationConfig/thinkingConfig/includeThoughts"),
            Some(&Value::Bool(true))
        );
        assert_eq!(
            seen[2].pointer("/request/generationConfig/thinkingConfig/includeThoughts"),
            None
        );
        assert_eq!(
            seen[3].pointer("/request/generationConfig/thinkingConfig/includeThoughts"),
            None
        );
    }

    #[test]
    fn normalizes_absolute_form_targets_and_prefers_run_env_upstream() {
        assert_eq!(
            normalize_request_target("http://127.0.0.1:8080/v1internal:streamGenerateContent?alt=sse"),
            "/v1internal:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            normalize_request_target("https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist"),
            "/v1internal:loadCodeAssist"
        );
        assert_eq!(normalize_request_target("/v1internal:generateContent"), "/v1internal:generateContent");
        assert_eq!(normalize_request_target("http://127.0.0.1:8080"), "/");

        let mut run_env = BTreeMap::new();
        run_env.insert(
            CCPA_BASE_URL_ENV.to_owned(),
            "http://127.0.0.1:19999".to_owned(),
        );
        assert_eq!(
            configured_upstream(&run_env).as_deref(),
            Some("http://127.0.0.1:19999")
        );
    }

    #[tokio::test]
    async fn rejects_oversized_content_length_with_413() {
        let proxy = ThoughtsProxy::start_with_upstream(Some("http://127.0.0.1:1".into()))
            .await
            .unwrap();
        let addr = proxy.base_url().strip_prefix("http://").unwrap();
        let mut sock = TcpStream::connect(addr).await.unwrap();
        let too_big = MAX_BODY_BYTES + 1;
        let req = format!(
            "POST /v1internal:generateContent HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {too_big}\r\n\r\n"
        );
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        sock.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 413"), "unexpected response: {resp}");
    }

    #[tokio::test]
    async fn bounds_request_line_header_chunk_size_and_trailer_framing() {
        let proxy = ThoughtsProxy::start_with_upstream(Some("http://127.0.0.1:1".into()))
            .await
            .unwrap();
        let addr = proxy.base_url().strip_prefix("http://").unwrap();

        // 1. Oversized request line without newline -> 431 immediately.
        let mut sock = TcpStream::connect(addr).await.unwrap();
        let huge_req = format!("POST /{} ", "a".repeat(MAX_HEADER_BYTES + 128));
        let _ = sock.write_all(huge_req.as_bytes()).await;
        let mut resp = String::new();
        tokio::time::timeout(Duration::from_secs(3), sock.read_to_string(&mut resp))
            .await
            .expect("oversized request line must not hang")
            .unwrap();
        assert!(resp.starts_with("HTTP/1.1 431"), "unexpected response: {resp}");

        // 2. Oversized header line without newline -> 431 immediately.
        let mut sock = TcpStream::connect(addr).await.unwrap();
        let huge_hdr = format!(
            "POST /v1internal:generateContent HTTP/1.1\r\nX-Big: {}",
            "b".repeat(MAX_HEADER_BYTES + 128)
        );
        let _ = sock.write_all(huge_hdr.as_bytes()).await;
        let mut resp = String::new();
        tokio::time::timeout(Duration::from_secs(3), sock.read_to_string(&mut resp))
            .await
            .expect("oversized header line must not hang")
            .unwrap();
        assert!(resp.starts_with("HTTP/1.1 431"), "unexpected response: {resp}");

        // 3. Oversized chunk-size line -> 413 immediately.
        let mut sock = TcpStream::connect(addr).await.unwrap();
        let huge_chunk = format!(
            "POST /v1internal:generateContent HTTP/1.1\r\nHost: {addr}\r\nTransfer-Encoding: chunked\r\n\r\n1;{}",
            "z".repeat(MAX_HEADER_BYTES + 128)
        );
        let _ = sock.write_all(huge_chunk.as_bytes()).await;
        let mut resp = String::new();
        tokio::time::timeout(Duration::from_secs(3), sock.read_to_string(&mut resp))
            .await
            .expect("oversized chunk-size line must not hang")
            .unwrap();
        assert!(resp.starts_with("HTTP/1.1 413"), "unexpected response: {resp}");

        // 4. Oversized trailer line -> 413 immediately.
        let mut sock = TcpStream::connect(addr).await.unwrap();
        let huge_trailer = format!(
            "POST /v1internal:generateContent HTTP/1.1\r\nHost: {addr}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nX-Trailer: {}",
            "t".repeat(MAX_HEADER_BYTES + 128)
        );
        let _ = sock.write_all(huge_trailer.as_bytes()).await;
        let mut resp = String::new();
        tokio::time::timeout(Duration::from_secs(3), sock.read_to_string(&mut resp))
            .await
            .expect("oversized trailer line must not hang")
            .unwrap();
        assert!(resp.starts_with("HTTP/1.1 413"), "unexpected response: {resp}");
    }

    #[tokio::test]
    async fn proxy_meters_sse_and_json_usage_for_parent_and_subagent_calls() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = upstream_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let Some(req) = read_http_request(&mut sock).await.unwrap() else {
                        return;
                    };
                    if req.target.contains("alt=sse") {
                        // Two SSE chunks: intermediate + final usageMetadata. Only final counts.
                        let sse = concat!(
                            "data: {\"response\":{\"candidates\":[],\"usageMetadata\":{\"promptTokenCount\":1000,\"cachedContentTokenCount\":400,\"candidatesTokenCount\":10,\"thoughtsTokenCount\":5,\"totalTokenCount\":1015}}}\n\n",
                            "data: {\"response\":{\"candidates\":[],\"modelVersion\":\"gemini-4-neon\",\"usageMetadata\":{\"promptTokenCount\":1000,\"cachedContentTokenCount\":400,\"candidatesTokenCount\":50,\"thoughtsTokenCount\":25,\"totalTokenCount\":1075}}}\n\n"
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        );
                        sock.write_all(resp.as_bytes()).await.unwrap();
                    } else {
                        // Non-streaming generateContent JSON response for a subagent call.
                        let body = r#"{"response":{"modelVersion":"gemini-3.8-flash","usageMetadata":{"promptTokenCount":500,"cachedContentTokenCount":200,"candidatesTokenCount":40,"thoughtsTokenCount":10,"totalTokenCount":550}}}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        sock.write_all(resp.as_bytes()).await.unwrap();
                    }
                });
            }
        });

        let mut proxy = ThoughtsProxy::start_with_upstream(Some(format!("http://{upstream_addr}")))
            .await
            .unwrap();
        let mut usage_rx = proxy.take_usage_rx().expect("usage rx");
        let client = reqwest::Client::new();

        // 1. Parent SSE call with cached input + thoughts tokens.
        let r1 = client
            .post(format!("{}/v1internal:streamGenerateContent?alt=sse", proxy.base_url()))
            .json(&json!({
                "project": "p1",
                "model": "gemini-4-neon-xhigh",
                "user_prompt_id": "conv-main########1",
                "request": {"contents": []}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), 200);
        let _ = r1.text().await.unwrap();
        let rep1 = tokio::time::timeout(Duration::from_secs(2), usage_rx.recv())
            .await
            .unwrap()
            .expect("parent usage report");
        assert_eq!(rep1.model, "gemini-4-neon-xhigh");
        assert_eq!(rep1.session_id.as_deref(), Some("conv-main"));
        assert_eq!(rep1.usage.input, 600);
        assert_eq!(rep1.usage.cache_read, 400);
        assert_eq!(rep1.usage.output, 75);
        assert_eq!(rep1.usage.unpriced_tokens, 0);
        // 600*3000 + 400*150 + 75*15000 = 1_800_000 + 60_000 + 1_125_000 = 2_985_000.
        assert_eq!(rep1.usage.cost_nanos, 2_985_000);

        // 2. Subagent non-SSE call with different session_id and model.
        let r2 = client
            .post(format!("{}/v1internal:generateContent", proxy.base_url()))
            .json(&json!({
                "project": "p1",
                "model": "gemini-3.8-flash-high",
                "user_prompt_id": "conv-sub-1########0",
                "request": {"contents": []}
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), 200);
        let _ = r2.text().await.unwrap();
        let rep2 = tokio::time::timeout(Duration::from_secs(2), usage_rx.recv())
            .await
            .unwrap()
            .expect("subagent usage report");
        assert_eq!(rep2.model, "gemini-3.8-flash-high");
        assert_eq!(rep2.session_id.as_deref(), Some("conv-sub-1"));
        assert_eq!(rep2.usage.input, 300);
        assert_eq!(rep2.usage.cache_read, 200);
        assert_eq!(rep2.usage.output, 50);
        assert_eq!(rep2.usage.unpriced_tokens, 0);
        // 300*750 + 200*75 + 50*3750 = 225_000 + 15_000 + 187_500 = 427_500.
        assert_eq!(rep2.usage.cost_nanos, 427_500);
    }

    #[test]
    fn thoughts_already_counted_in_candidates_are_not_double_billed() {
        let val = json!({
            "response": {
                "usageMetadata": {
                    "promptTokenCount": 100,
                    "candidatesTokenCount": 50,
                    "thoughtsTokenCount": 20,
                    "totalTokenCount": 150
                }
            }
        });
        let (_, usage) = extract_usage_from_value(&val).unwrap();
        assert_eq!(usage.input, 100);
        assert_eq!(usage.output, 50);
    }

    #[test]
    fn extracts_antigravity_request_id_conversation_and_marks_checkpoints_auxiliary() {
        let main_body = serde_json::to_vec(&json!({
            "model": "gemini-4-neon-high",
            "requestId": "agent/1f7e97cf-57e8-4584-aa47-9e7e18c9f135/1797868875785/686c41a0/1",
            "requestType": "agent",
            "request": { "sessionId": "4129745074480855000", "contents": [] }
        }))
        .unwrap();
        let main_meta = extract_request_meta(&main_body);
        assert_eq!(main_meta.model.as_deref(), Some("gemini-4-neon-high"));
        assert_eq!(
            main_meta.session_id.as_deref(),
            Some("1f7e97cf-57e8-4584-aa47-9e7e18c9f135")
        );
        assert!(!main_meta.is_auxiliary);

        let sub_body = serde_json::to_vec(&json!({
            "model": "gemini-4-neon-high",
            "requestId": "agent/44fcc191-a5de-49d2-86b9-64652c0f5047/1797868884079/fcbce1e2/1",
            "requestType": "agent",
            "request": { "sessionId": "-6195283604280817235", "contents": [] }
        }))
        .unwrap();
        let sub_meta = extract_request_meta(&sub_body);
        assert_eq!(
            sub_meta.session_id.as_deref(),
            Some("44fcc191-a5de-49d2-86b9-64652c0f5047")
        );
        assert!(!sub_meta.is_auxiliary);

        let ckpt_body = serde_json::to_vec(&json!({
            "model": "gemini-3.5-flash-lite",
            "requestId": "checkpoint/d8cd4473-989a-45c8-8bcb-784bf86e8e3c",
            "requestType": "checkpoint",
            "request": { "sessionId": "4129745074480855000", "contents": [] }
        }))
        .unwrap();
        let ckpt_meta = extract_request_meta(&ckpt_body);
        assert_eq!(ckpt_meta.model.as_deref(), Some("gemini-3.5-flash-lite"));
        assert_eq!(ckpt_meta.session_id, None);
        assert!(ckpt_meta.is_auxiliary);

        // Numeric /request/sessionId alone must not be compared against ACP UUIDs.
        let numeric_only = serde_json::to_vec(&json!({
            "model": "gemini-4-neon",
            "request": { "sessionId": "4129745074480855000", "contents": [] }
        }))
        .unwrap();
        assert_eq!(extract_request_meta(&numeric_only).session_id, None);
    }

    #[tokio::test]
    async fn proxy_handles_gzipped_request_bodies_for_thoughts_and_usage() {
        let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream_listener.local_addr().unwrap();
        let seen_include_thoughts: Arc<Mutex<Option<bool>>> = Arc::new(Mutex::new(None));
        let seen_clone = seen_include_thoughts.clone();

        tokio::spawn(async move {
            let Ok((mut sock, _)) = upstream_listener.accept().await else {
                return;
            };
            let Some(req) = read_http_request(&mut sock).await.unwrap() else {
                return;
            };
            let plain = decompress_gzip_bounded(&req.body, MAX_BODY_BYTES)
                .expect("upstream body remains gzip-encoded");
            let val: Value = serde_json::from_slice(&plain).unwrap();
            *seen_clone.lock().await = val
                .pointer("/request/generationConfig/thinkingConfig/includeThoughts")
                .and_then(Value::as_bool);
            let sse = "data: {\"response\":{\"modelVersion\":\"gemini-4-neon\",\"usageMetadata\":{\"promptTokenCount\":2000,\"cachedContentTokenCount\":1000,\"candidatesTokenCount\":40,\"thoughtsTokenCount\":60,\"totalTokenCount\":2100}}}\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let mut proxy = ThoughtsProxy::start_with_upstream(Some(format!("http://{upstream_addr}")))
            .await
            .unwrap();
        let mut usage_rx = proxy.take_usage_rx().expect("usage rx");

        let raw = serde_json::to_vec(&json!({
            "model": "gemini-4-neon-xhigh",
            "requestId": "agent/root-conv-1/1797868875785/traj-1/1",
            "requestType": "agent",
            "request": { "sessionId": "4129745074480855000", "contents": [] }
        }))
        .unwrap();
        let gz = compress_gzip(&raw).unwrap();
        let resp = reqwest::Client::new()
            .post(format!("{}/v1internal:streamGenerateContent?alt=sse", proxy.base_url()))
            .header("content-type", "application/json")
            .header("content-encoding", "gzip")
            .body(gz)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let _ = resp.text().await.unwrap();

        assert_eq!(*seen_include_thoughts.lock().await, Some(true));
        let rep = tokio::time::timeout(Duration::from_secs(2), usage_rx.recv())
            .await
            .unwrap()
            .expect("gzipped usage report");
        assert_eq!(rep.model, "gemini-4-neon-xhigh");
        assert_eq!(rep.session_id.as_deref(), Some("root-conv-1"));
        assert!(!rep.is_auxiliary);
        assert_eq!(rep.usage.input, 1000);
        assert_eq!(rep.usage.cache_read, 1000);
        assert_eq!(rep.usage.output, 100);
    }
}
