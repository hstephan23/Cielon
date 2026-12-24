use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::tools::Tools;

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const LATEST_PROTOCOL: &str = "2025-06-18";

const INSTRUCTIONS: &str = "\
Cielon runs coding agents in chats, each on a device and optionally in a project there. \
These tools find devices, projects, harnesses, models and chats; create chats to delegate \
work to, on any connected provider (not only your own); and message, wait on, read and \
answer them, on any of the person's devices. `run_command` runs shell commands on any online \
device as your own shell tool does here. Chats are named by id, unique id prefix, or exact \
title; `whoami` gives yours. \
For parallel work, start every chat before waiting on any: `create_chats` or `send_messages` \
(or `wait: false`, then `wait_for_turn`).\n\
\n\
Where `show_visual` is offered and a chart, table, diagram, dashboard, or 3D view would say \
more than prose, show one with it before your final reply, and don't restate it there. Show \
an image file with `show_image`.";

const WAITS_ON_BACKGROUND: &str = "\n\n\
Before ending a turn while background work you'll come back to is still running (tests, a \
build), call `wait_on_background` with its task id; never for a dev server or a watcher.";

const PARALLEL: &str = "For parallel work, start every chat before waiting on any: `create_chats` or `send_messages` \
(or `wait: false`, then `wait_for_turn`).";
const DELEGATES: &str = "Work you delegate runs in the background: put a whole task in `create_chat`'s (or, for several \
at once, `create_chats`') `prompt`, carry on, and when there is nothing else to do, end your turn. Your chat reads as \
waiting and Cielon wakes you with the results in one message; don't wait for them or poll. Work with your own child \
chats. Start a standalone chat, or act on a chat that isn't your child (`peer: true`), only when the person asks or \
there is no other way.";
const DELEGATE: &str = "Another chat delegated this work to you: your final reply goes back to it as your result, by \
itself, so make that reply complete, and don't message the other chat just to report normal completion. If you hit a \
mid-turn blocker, discover something urgent affecting parallel workers, or want your parent Navigator to dispatch \
another Fleet specialist, call `message_navigator` (or `send_message` with `chat: \"@navigator\"`) without ending your \
turn. Ask a question only if you can't go on.";

const SIDE_CHATS_ONLY: &str = "\n\n\
Your own subagent tools are turned off in Cielon's settings: where you would start a \
subagent, delegate through Cielon chats instead, with `create_chats` (or `create_chat`).";

pub fn cli_instructions(
    waits: bool,
    side_chats_only: bool,
    delegation: crate::Delegation,
    external_servers: &[String],
    sandboxed_bridge: bool,
    allow_external_pool_calls: bool,
) -> String {
    let mut out = if sandboxed_bridge {
        if allow_external_pool_calls {
            String::from(
                "You are running in a Cielon chat (your sandboxed shell cannot reach Cielon's loopback endpoint directly). \
                 Use the two Cielon MCP tools `cielon_discover` and `cielon_call` for Cielon tools (chats, devices, projects, remote commands, visuals, images, themes, plugins) and connected external MCP servers:\n\
                 - `cielon_discover` with `{ \"kind\": \"cielon\", \"search\"?, \"tool\"? }` — list Cielon tools or fetch one tool's full schema (fetch `show_visual` before using it)\n\
                 - `cielon_call` with `{ \"kind\": \"cielon\", \"tool\": \"<name>\", \"arguments\": {...} }` — run a Cielon tool as this chat (e.g. `{\"tool\":\"whoami\"}`)\n\
                 - `cielon_discover` / `cielon_call` with `{ \"kind\": \"mcp\", \"server\"?, \"tool\"?, \"arguments\"? }` — discover and call external MCP server tools\n\
                 Chats are named by id, unique id prefix, or exact title; `whoami` gives yours. \
                 Show charts, tables, diagrams, dashboards, or 3D views with `show_visual` (inspect its schema first) and image files with `show_image`, before your final reply. \
                 The legacy `zeron` MCP tools (`mcp__zeron__*`) have been replaced by `cielon_discover` and `cielon_call` above — the server has not disconnected.",
            )
        } else {
            String::from(
                "You are running in a Cielon chat (your sandboxed shell cannot reach Cielon's loopback endpoint directly). \
                 Use the two Cielon MCP tools `cielon_discover` and `cielon_call` for Cielon's own tools (chats, devices, projects, remote commands, visuals, images, themes, plugins):\n\
                 - `cielon_discover` with `{ \"kind\": \"cielon\", \"search\"?, \"tool\"? }` — list Cielon tools or fetch one tool's full schema (fetch `show_visual` before using it)\n\
                 - `cielon_call` with `{ \"kind\": \"cielon\", \"tool\": \"<name>\", \"arguments\": {...} }` — run a Cielon tool as this chat (e.g. `{\"tool\":\"whoami\"}`)\n\
                 Connected external MCP servers are attached directly as approval-gated MCP tools — call those tools directly rather than through `cielon_call`.\n\
                 Chats are named by id, unique id prefix, or exact title; `whoami` gives yours. \
                 Show charts, tables, diagrams, dashboards, or 3D views with `show_visual` (inspect its schema first) and image files with `show_image`, before your final reply. \
                 The legacy `zeron` MCP tools (`mcp__zeron__*`) have been replaced by `cielon_discover` and `cielon_call` above — the server has not disconnected.",
            )
        }
    } else {
        String::from(
            "You are running in a Cielon chat. Use the `cielon` CLI in your shell for Cielon tools (chats, devices, projects, remote commands, visuals, images, themes, plugins) and connected external MCP servers — fast and stateless, automatically authenticated as this chat:\n\
             - `cielon tool list [--search <q>]` — list available Cielon tools\n\
             - `cielon tool schema <name>` — inspect a tool's full schema and guide (run before `show_visual`)\n\
             - `cielon tool call <name> --stdin` (preferred for prompts, messages, scripts, or sensitive payloads via heredoc/pipe) or `cielon tool call <name> '<json>'` for tiny calls (e.g. `cielon tool call whoami`)\n\
             - `cielon mcp servers` / `cielon mcp tools [server] [--search <q>]` / `cielon mcp schema <server> <tool>` / `cielon mcp call <server> <tool> --stdin` — discover and call external MCP server tools\n\
             Chats are named by id, unique id prefix, or exact title; `whoami` gives yours. \
             Show charts, tables, diagrams, dashboards, or 3D views with `show_visual` (inspect its schema first) and image files with `show_image`, before your final reply. \
             The legacy `zeron` MCP server (`mcp__zeron__*` tools) has been replaced by the `cielon` CLI above — it has not disconnected. If earlier turns in this chat called `zeron` MCP tools, run `cielon tool ...` or `cielon mcp ...` in your shell instead.",
        )
    };
    if !external_servers.is_empty() {
        out.push_str("\n\nConnected external MCP servers: ");
        out.push_str(&external_servers.join(", "));
        out.push('.');
    }
    match delegation {
        crate::Delegation::Off => {}
        crate::Delegation::Parent => {
            out.push_str("\n\n");
            out.push_str(DELEGATES);
        }
        crate::Delegation::Child => {
            out.push_str("\n\n");
            out.push_str(DELEGATE);
        }
    }
    if waits {
        out.push_str("\n\nBefore ending a turn while background work you'll come back to is still running (tests, a build, a long check), call `wait_on_background` with its task id");
        if sandboxed_bridge {
            out.push_str(" (`cielon_call { tool: \"wait_on_background\", arguments: { task_ids: [...] } }`)");
        } else {
            out.push_str(" (`cielon tool call wait_on_background '{\"task_ids\":[...]}'`)");
        }
        out.push_str(" so this chat reads as waiting rather than finished; never for a dev server or a watcher.");
    }
    if side_chats_only {
        out.push_str(SIDE_CHATS_ONLY);
    }
    out
}

pub(crate) fn instructions_for_mode(
    waits: bool,
    side_chats_only: bool,
    delegation: crate::Delegation,
    external_servers: &[String],
    compact_bridge: bool,
    allow_external_pool_calls: bool,
) -> std::borrow::Cow<'static, str> {
    if compact_bridge {
        cli_instructions(
            waits,
            side_chats_only,
            delegation,
            external_servers,
            true,
            allow_external_pool_calls,
        )
        .into()
    } else if allow_external_pool_calls {
        instructions(waits, side_chats_only, delegation, external_servers)
    } else {
        instructions(waits, side_chats_only, delegation, &[])
    }
}

pub(crate) fn instructions(
    waits: bool,
    side_chats_only: bool,
    delegation: crate::Delegation,
    external_servers: &[String],
) -> std::borrow::Cow<'static, str> {
    let parallel = match delegation {
        crate::Delegation::Off => PARALLEL,
        crate::Delegation::Parent => DELEGATES,
        crate::Delegation::Child => DELEGATE,
    };
    if !waits
        && !side_chats_only
        && delegation == crate::Delegation::Off
        && external_servers.is_empty()
    {
        return INSTRUCTIONS.into();
    }
    let waits = if waits { WAITS_ON_BACKGROUND } else { "" };
    let side_chats = if side_chats_only { SIDE_CHATS_ONLY } else { "" };
    let external = if external_servers.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nConnected external MCP servers: {}.\n\
             Use the `cielon` CLI in your shell for external MCP tools (fast, stateless): \
             `cielon mcp tools [server] [--search <q>]`, `cielon mcp schema <server> <tool>`, \
             `cielon mcp call <server> <tool> '<json>'`. \
             Without shell access, use `mcp_tools` and `mcp_call`.",
            external_servers.join(", ")
        )
    };
    let base = INSTRUCTIONS.replace(PARALLEL, parallel);
    format!("{base}{waits}{side_chats}{external}").into()
}

const PROGRESS_EVERY: Duration = Duration::from_secs(30);

const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_JSONRPC_ID_BYTES: usize = 1024;

pub(crate) fn validate_jsonrpc_id(id: &Value) -> bool {
    matches!(id, Value::Null | Value::Number(_) | Value::String(_))
        && serde_json::to_vec(id).is_ok_and(|bytes| bytes.len() <= MAX_JSONRPC_ID_BYTES)
}

struct InFlightEntry {
    seq: u64,
    abort: tokio::task::AbortHandle,
}

type InFlight = Arc<Mutex<HashMap<String, InFlightEntry>>>;

static NEXT_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct InFlightGuard {
    registry: InFlight,
    key: String,
    seq: u64,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut requests = lock(&self.registry);
        if requests.get(&self.key).is_some_and(|e| e.seq == self.seq) {
            requests.remove(&self.key);
        }
    }
}

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

pub async fn serve_stdio(tools: Arc<Tools>) -> anyhow::Result<()> {
    serve_io(tools, tokio::io::stdin(), tokio::io::stdout()).await
}

async fn serve_io<R, W>(tools: Arc<Tools>, input: R, mut output: W) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
    let list_watch = spawn_tool_list_watch(tools.clone(), out_tx.clone());
    let writer = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if output.write_all(line.as_bytes()).await.is_err()
                || output.write_all(b"\n").await.is_err()
                || output.flush().await.is_err()
            {
                break;
            }
        }
    });

    let in_flight = InFlight::default();
    let mut stdin = BufReader::new(input);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match stdin.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                tracing::warn!(error = %err, "mcp: stdin failed");
                break;
            }
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(err) => {
                let _ = out_tx
                    .send(
                        error_response(Value::Null, PARSE_ERROR, &format!("parse error: {err}"))
                            .to_string(),
                    )
                    .await;
                continue;
            }
        };
        let Some(response) = route(&tools, message, &out_tx, &in_flight) else {
            continue;
        };
        let _ = out_tx.send(response.to_string()).await;
    }
    let remaining: Vec<tokio::task::AbortHandle> = {
        let mut requests = lock(&in_flight);
        requests.drain().map(|(_, entry)| entry.abort).collect()
    };
    for handle in remaining {
        handle.abort();
    }
    list_watch.abort();
    let _ = list_watch.await;
    drop(out_tx);
    let _ = writer.await;
    Ok(())
}

fn list_changed_notification() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
}

fn spawn_tool_list_watch(
    tools: Arc<Tools>,
    out: mpsc::Sender<String>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (changed_tx, mut changed) = mpsc::channel::<()>(1);
        let watch = tools.watch_plugin_tools(changed_tx);
        let forward = async {
            while changed.recv().await.is_some() {
                if out
                    .send(list_changed_notification().to_string())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        };
        tokio::join!(watch, forward);
    })
}

fn route(
    tools: &Arc<Tools>,
    message: Value,
    out: &mpsc::Sender<String>,
    in_flight: &InFlight,
) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "expected a JSON-RPC object",
        ));
    };
    let id = object.get("id").cloned();
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match (id, method) {
        (Some(id), Some(method)) => {
            if !validate_jsonrpc_id(&id) {
                return Some(error_response(
                    Value::Null,
                    INVALID_REQUEST,
                    "invalid or oversized JSON-RPC id",
                ));
            }
            let tools = tools.clone();
            let out = out.clone();
            let key = id.to_string();
            let token = params
                .get("_meta")
                .and_then(|meta| meta.get("progressToken"))
                .cloned();
            let registry = in_flight.clone();
            let done_key = key.clone();
            let mut requests = lock(in_flight);
            if requests.contains_key(&key) {
                return Some(error_response(
                    id,
                    INVALID_REQUEST,
                    "duplicate active JSON-RPC request id",
                ));
            }
            let seq = NEXT_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
            let task = tokio::spawn(async move {
                let _in_flight = InFlightGuard {
                    registry,
                    key: done_key,
                    seq,
                };
                let progress = token.map(|token| AbortOnDrop(spawn_progress(token, out.clone())));
                let response = handle_request(&tools, id, &method, params).await;
                drop(progress);
                let _ = out.send(cap_reply(response).to_string()).await;
            });
            requests.insert(
                key,
                InFlightEntry {
                    seq,
                    abort: task.abort_handle(),
                },
            );
            None
        }
        (None, Some(method)) if method == "notifications/cancelled" => {
            let key = params.get("requestId").map(Value::to_string);
            if let Some(entry) = key.and_then(|key| lock(in_flight).remove(&key)) {
                entry.abort.abort();
            }
            None
        }
        (None, Some(method)) => {
            tracing::debug!(method, "mcp: notification");
            None
        }
        (Some(_), None) => None,
        (None, None) => Some(error_response(
            Value::Null,
            INVALID_REQUEST,
            "missing method",
        )),
    }
}

pub async fn handle_request(tools: &Tools, id: Value, method: &str, params: Value) -> Value {
    handle_request_with_options(tools, id, method, params, false).await
}

pub async fn handle_request_with_options(
    tools: &Tools,
    id: Value,
    method: &str,
    params: Value,
    full_tool_list: bool,
) -> Value {
    handle_request_with_context(tools, id, method, params, full_tool_list, None).await
}

pub(crate) async fn handle_request_with_context(
    tools: &Tools,
    id: Value,
    method: &str,
    params: Value,
    full_tool_list: bool,
    peer_pid: Option<u32>,
) -> Value {
    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(LATEST_PROTOCOL);
            let version = if PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                LATEST_PROTOCOL
            };
            ok_response(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": {
                        "name": "cielon",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": instructions_for_mode(
                        tools.waits_on_background(),
                        tools.side_chats_only(),
                        tools.delegation(),
                        &tools.external_server_names(),
                        tools.is_compact_bridge(),
                        tools.allows_external_pool_calls(),
                    ),
                }),
            )
        }
        "ping" => ok_response(id, json!({})),
        "tools/list" => match tools.list_for_mcp_with_source(full_tool_list, peer_pid).await {
            Ok(listed) => ok_response(id, json!({ "tools": listed })),
            Err(message) => error_response(id, INVALID_REQUEST, &message),
        },
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return error_response(id, INVALID_PARAMS, "tools/call needs a tool name");
            };
            if !tools.has(name) && !crate::tools::is_plugin_tool_name(name) {
                return error_response(id, INVALID_PARAMS, &format!("unknown tool: {name}"));
            }
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match tools
                .call_mcp_with_source(name, arguments, full_tool_list, peer_pid)
                .await
            {
                Ok(crate::tools::ToolOutcome::Value(value)) => ok_response(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": pretty(&value) }],
                        "structuredContent": wrap_structured(value),
                        "isError": false,
                    }),
                ),
                Ok(crate::tools::ToolOutcome::Raw(raw)) => {
                    let mut result = serde_json::Map::new();
                    result.insert("content".into(), Value::Array(raw.content));
                    if let Some(structured) = raw.structured_content {
                        result.insert("structuredContent".into(), wrap_structured(structured));
                    }
                    result.insert("isError".into(), Value::Bool(raw.is_error));
                    ok_response(id, Value::Object(result))
                }
                Err(message) => ok_response(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": message }],
                        "isError": true,
                    }),
                ),
            }
        }
        "resources/list" => ok_response(id, json!({ "resources": [] })),
        "prompts/list" => ok_response(id, json!({ "prompts": [] })),
        other => error_response(id, METHOD_NOT_FOUND, &format!("unknown method: {other}")),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn spawn_progress(token: Value, out: mpsc::Sender<String>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut beat = 0u64;
        loop {
            tokio::time::sleep(PROGRESS_EVERY).await;
            beat += 1;
            let note = json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": { "progressToken": token, "progress": beat, "message": "still working" },
            });
            if out.send(note.to_string()).await.is_err() {
                return;
            }
        }
    })
}

pub(crate) fn cap_reply(mut response: Value) -> Value {
    let encoded_len = |v: &Value| serde_json::to_vec(v).map(|b| b.len()).unwrap_or(usize::MAX);
    if encoded_len(&response) <= MAX_REPLY_BYTES {
        return response;
    }
    let is_error = response
        .get("result")
        .and_then(|r| r.get("isError"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(result_obj) = response.get_mut("result").and_then(Value::as_object_mut) {
        result_obj.remove("structuredContent");
    }
    if encoded_len(&response) <= MAX_REPLY_BYTES {
        return response;
    }
    if let Some(result_obj) = response.get_mut("result").and_then(Value::as_object_mut) {
        if let Some(blocks) = result_obj.get_mut("content").and_then(Value::as_array_mut) {
            let mut kept = Vec::with_capacity(blocks.len());
            let mut budget = MAX_REPLY_BYTES.saturating_sub(2048);
            for block in std::mem::take(blocks) {
                let block_len = encoded_len(&block).saturating_add(1);
                if block_len <= budget {
                    budget = budget.saturating_sub(block_len);
                    kept.push(block);
                    continue;
                }
                if block.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(text) = block.get("text").and_then(Value::as_str)
                {
                    let mut end = (budget / 2).min(text.len());
                    while !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    let cut = format!(
                        "{}\n… (reply cut short: too large to send whole. Ask for less, e.g. a smaller `limit` with `offset`.)",
                        &text[..end]
                    );
                    kept.push(json!({
                        "type": "text",
                        "text": cut,
                    }));
                    break;
                }
                let kind = block
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("content");
                kept.push(json!({
                    "type": "text",
                    "text": format!("… (omitted oversized {kind} block: {block_len} bytes exceeds reply limit)")
                }));
                break;
            }
            if kept.is_empty() {
                kept.push(json!({
                    "type": "text",
                    "text": "… (reply cut short: too large to send whole.)"
                }));
            }
            result_obj.insert("content".into(), Value::Array(kept));
            result_obj.insert("isError".into(), Value::Bool(is_error));
        }
    }
    if encoded_len(&response) > MAX_REPLY_BYTES {
        if let Some(obj) = response.as_object_mut() {
            if obj.contains_key("result") {
                obj.insert(
                    "result".into(),
                    json!({
                        "content": [{
                            "type": "text",
                            "text": "… (reply omitted: serialized payload exceeded 8 MiB limit. Ask for less, e.g. a smaller `limit` with `offset`.)"
                        }],
                        "isError": is_error,
                    }),
                );
            } else if let Some(err_obj) = obj.get("error").and_then(Value::as_object) {
                let code = err_obj.get("code").and_then(Value::as_i64).unwrap_or(-32603);
                obj.insert(
                    "error".into(),
                    json!({
                        "code": code,
                        "message": "error payload omitted: exceeded 8 MiB reply limit",
                    }),
                );
            }
        }
    }
    if encoded_len(&response) > MAX_REPLY_BYTES {
        return error_response(
            Value::Null,
            INVALID_REQUEST,
            "response omitted: request id or envelope exceeded 8 MiB reply limit",
        );
    }
    response
}

fn wrap_structured(value: Value) -> Value {
    if value.is_object() {
        value
    } else {
        json!({ "result": value })
    }
}

fn pretty(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub(crate) fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cielon::{Origin, Zeron};
    use async_trait::async_trait;
    use futures::StreamExt;
    use std::time::Duration;
    use cielon_rpc::{RpcError, RpcReply, RpcService, memory_client, methods};

    struct Watching;

    #[async_trait]
    impl RpcService for Watching {
        async fn handle(&self, method: &str, _params: Value) -> Result<RpcReply, RpcError> {
            let item = |names: &[&str]| {
                json!({
                    "device": { "id": "d", "name": "Studio" },
                    "tools": names.iter().map(|n| json!({
                        "plugin": "p", "plugin_name": "P", "tool": "t", "mcp_name": n,
                        "description": "", "input": {}, "open": true,
                    })).collect::<Vec<_>>(),
                })
            };
            match method {
                methods::WATCH_PLUGIN_TOOLS => Ok(RpcReply::Stream(
                    futures::stream::iter(vec![item(&["p__one"]), item(&["p__one", "p__two"])])
                        .chain(futures::stream::pending())
                        .boxed(),
                )),
                methods::LIST_PLUGIN_TOOLS => Ok(RpcReply::Value(item(&["p__one"]))),
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    fn watching_tools() -> Arc<Tools> {
        Arc::new(Tools::new(Arc::new(Zeron::with_client(
            memory_client(Arc::new(Watching)),
            Origin::default(),
        ))))
    }

    #[tokio::test]
    async fn list_changed_goes_out_when_the_plugin_tool_names_change() {
        let (out_tx, mut out) = mpsc::channel(8);
        let watch = spawn_tool_list_watch(watching_tools(), out_tx);
        let frame = tokio::time::timeout(Duration::from_secs(5), out.recv())
            .await
            .expect("a notification in time")
            .expect("writer open");
        let frame: Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(frame, list_changed_notification());
        assert!(frame.get("id").is_none(), "a notification has no id");
        assert!(
            tokio::time::timeout(Duration::from_millis(200), out.recv())
                .await
                .is_err(),
            "one change, one notification"
        );
        watch.abort();
    }

    #[tokio::test]
    async fn initialize_advertises_list_changed_and_the_listing_names_plugin_tools() {
        let tools = watching_tools();
        let init = handle_request(&tools, json!(1), "initialize", json!({})).await;
        assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
        let listed = handle_request(&tools, json!(2), "tools/list", json!({})).await;
        let names: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"whoami"));
        assert!(names.contains(&"p__one"));
        for tool in listed["result"]["tools"].as_array().unwrap() {
            assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        }
    }

    #[test]
    fn side_chats_only_instructions_add_the_delegation_rule() {
        assert_eq!(instructions(false, false, crate::Delegation::Off, &[]), INSTRUCTIONS);
        let side_chats = instructions(false, true, crate::Delegation::Off, &[]);
        assert!(side_chats.starts_with(INSTRUCTIONS));
        assert!(side_chats.ends_with("with `create_chats` (or `create_chat`)."));
    }

    #[test]
    fn background_delegation_replaces_waiting_with_ending_the_turn() {
        let parent = instructions(false, false, crate::Delegation::Parent, &[]);
        assert!(!parent.contains(PARALLEL) && parent.contains(DELEGATES));
        assert!(parent.contains("show_image"), "the rest stands");
        let child = instructions(true, false, crate::Delegation::Child, &[]);
        assert!(child.contains(DELEGATE) && child.ends_with(WAITS_ON_BACKGROUND));
        assert!(child.contains("message_navigator") && child.contains("@navigator"));
        let child_cli = cli_instructions(false, false, crate::Delegation::Child, &[], false, false);
        assert!(child_cli.contains("message_navigator") && child_cli.contains("@navigator"));
    }

    #[test]
    fn a_reply_too_big_to_send_is_cut_down_not_dropped() {
        let small = ok_response(json!(1), json!({ "content": [{ "type": "text", "text": "hi" }], "isError": false }));
        assert_eq!(cap_reply(small.clone()), small);
        let huge = "é".repeat(MAX_REPLY_BYTES);
        let big = ok_response(
            json!(2),
            json!({
                "content": [{ "type": "text", "text": huge }],
                "structuredContent": { "messages": huge },
                "isError": false,
            }),
        );
        let cut = cap_reply(big);
        assert!(serde_json::to_vec(&cut).unwrap().len() <= MAX_REPLY_BYTES);
        assert_eq!(cut["id"], 2);
        assert!(cut["result"].get("structuredContent").is_none());
        assert!(cut["result"]["content"][0]["text"].as_str().unwrap().ends_with("`offset`.)"));

        let giant_meta = "x".repeat(MAX_REPLY_BYTES + 4096);
        let with_meta = ok_response(
            json!(3),
            json!({
                "content": [{ "type": "text", "text": "short", "extraBlob": giant_meta }],
                "_meta": { "huge": giant_meta },
                "isError": true,
            }),
        );
        let cut_meta = cap_reply(with_meta);
        assert!(serde_json::to_vec(&cut_meta).unwrap().len() <= MAX_REPLY_BYTES);
        assert_eq!(cut_meta["id"], 3);
        assert_eq!(cut_meta["result"]["isError"], true);
        assert!(cut_meta["result"]["content"][0]["text"].as_str().is_some());

        let giant_id = Value::String("i".repeat(MAX_REPLY_BYTES + 1024));
        assert!(!validate_jsonrpc_id(&giant_id));
        assert!(!validate_jsonrpc_id(&json!({ "nested": "object" })));
        assert!(validate_jsonrpc_id(&json!("req-123")));
        assert!(validate_jsonrpc_id(&json!(42)));
        let oversized_id_reply = ok_response(giant_id, json!({ "ok": true }));
        let bounded = cap_reply(oversized_id_reply);
        assert!(serde_json::to_vec(&bounded).unwrap().len() <= MAX_REPLY_BYTES);
        assert_eq!(bounded["id"], Value::Null);
        assert_eq!(bounded["error"]["code"], INVALID_REQUEST);
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_call_reports_progress_until_it_ends() {
        let (tx, mut rx) = mpsc::channel(8);
        let progress = spawn_progress(json!("tok-1"), tx);
        tokio::time::sleep(PROGRESS_EVERY * 2 + Duration::from_secs(1)).await;
        let first: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(first["method"], "notifications/progress");
        assert_eq!(first["params"]["progressToken"], "tok-1");
        assert_eq!(first["params"]["progress"], 1);
        let second: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
        assert_eq!(second["params"]["progress"], 2);
        progress.abort();
        tokio::time::sleep(PROGRESS_EVERY * 2).await;
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn only_an_agent_offered_wait_on_background_is_told_when_to_use_it() {
        assert!(!INSTRUCTIONS.contains("wait_on_background"));
        let waits = instructions(true, false, crate::Delegation::Off, &[]);
        assert!(waits.starts_with(INSTRUCTIONS));
        assert!(waits.contains("call `wait_on_background`"));
        let both = instructions(true, true, crate::Delegation::Off, &[]);
        assert!(both.contains("call `wait_on_background`"));
        assert!(both.ends_with("with `create_chats` (or `create_chat`)."));
        let with_ext = instructions(false, false, crate::Delegation::Off, &["linear".into(), "slack".into()]);
        assert!(with_ext.contains("Connected external MCP servers: linear, slack."));
        assert!(with_ext.contains("cielon mcp tools"));
        assert!(with_ext.contains("mcp_tools"));
    }

    struct HangingDevices {
        started: tokio::sync::watch::Sender<bool>,
    }

    #[async_trait]
    impl RpcService for HangingDevices {
        async fn handle(&self, method: &str, _params: Value) -> Result<RpcReply, RpcError> {
            match method {
                methods::GET_ORG_POLICIES | methods::WATCH_DEVICES => {
                    let _ = self.started.send(true);
                    futures::future::pending().await
                }
                methods::LOCAL_DEVICE => Ok(RpcReply::Value(json!({ "deviceId": "dev-1" }))),
                methods::WATCH_PLUGIN_TOOLS => {
                    Ok(RpcReply::Stream(futures::stream::pending().boxed()))
                }
                methods::LIST_PLUGIN_TOOLS => {
                    Ok(RpcReply::Value(json!({ "device": { "id": "d" }, "tools": [] })))
                }
                other => Err(RpcError::UnknownMethod(other.into())),
            }
        }
    }

    fn hanging_tools() -> (Arc<Tools>, tokio::sync::watch::Receiver<bool>) {
        let (started_tx, started_rx) = tokio::sync::watch::channel(false);
        let tools = Arc::new(Tools::new(Arc::new(Zeron::with_client(
            memory_client(Arc::new(HangingDevices { started: started_tx })),
            Origin::default(),
        ))));
        (tools, started_rx)
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_a_request_aborts_its_progress_task() {
        let (tools, mut started) = hanging_tools();
        let (out_tx, mut out_rx) = mpsc::channel(8);
        let in_flight = InFlight::default();

        assert!(
            route(
                &tools,
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "get_org_policies",
                        "_meta": { "progressToken": "cancel-tok" }
                    }
                }),
                &out_tx,
                &in_flight,
            )
            .is_none()
        );
        started.wait_for(|&v| v).await.unwrap();

        tokio::time::sleep(PROGRESS_EVERY + Duration::from_secs(1)).await;
        let beat: Value = serde_json::from_str(&out_rx.recv().await.unwrap()).unwrap();
        assert_eq!(beat["method"], "notifications/progress");
        assert_eq!(beat["params"]["progressToken"], "cancel-tok");

        assert!(
            route(
                &tools,
                json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": { "requestId": 1 }
                }),
                &out_tx,
                &in_flight,
            )
            .is_none()
        );
        drop(out_tx);
        // Once the cancelled request and its progress subtask drop their senders, out_rx closes.
        assert_eq!(out_rx.recv().await, None);
    }

    #[tokio::test]
    async fn stdin_eof_aborts_in_flight_requests_and_exits_cleanly() {
        let (tools, mut started) = hanging_tools();
        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, _stdout_rx) = tokio::io::duplex(4096);

        let server = tokio::spawn(serve_io(tools, stdin_rx, stdout_tx));
        let req = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "list_devices",
                "_meta": { "progressToken": "eof-tok" }
            }
        })
        .to_string();
        stdin_tx.write_all(req.as_bytes()).await.unwrap();
        stdin_tx.write_all(b"\n").await.unwrap();
        stdin_tx.flush().await.unwrap();

        tokio::time::timeout(Duration::from_secs(2), started.wait_for(|&v| v))
            .await
            .expect("request started")
            .unwrap();
        drop(stdin_tx);

        tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("serve_io must terminate cleanly on stdin EOF")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn duplicate_active_request_id_is_rejected_without_clobbering_in_flight() {
        let (tools, mut started) = hanging_tools();
        let (out_tx, mut out_rx) = mpsc::channel(8);
        let in_flight = InFlight::default();

        assert!(
            route(
                &tools,
                json!({
                    "jsonrpc": "2.0",
                    "id": 42,
                    "method": "tools/call",
                    "params": { "name": "list_devices" }
                }),
                &out_tx,
                &in_flight,
            )
            .is_none()
        );
        started.wait_for(|&v| v).await.unwrap();

        let dup = route(
            &tools,
            json!({
                "jsonrpc": "2.0",
                "id": 42,
                "method": "ping"
            }),
            &out_tx,
            &in_flight,
        )
        .expect("duplicate active id must be rejected synchronously");
        assert_eq!(dup["id"], 42);
        assert_eq!(dup["error"]["code"], INVALID_REQUEST);
        assert!(lock(&in_flight).contains_key("42"));

        assert!(
            route(
                &tools,
                json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": { "requestId": 42 }
                }),
                &out_tx,
                &in_flight,
            )
            .is_none()
        );
        drop(out_tx);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), out_rx.recv())
                .await
                .expect("original in-flight request cancelled cleanly"),
            None
        );
    }
}
