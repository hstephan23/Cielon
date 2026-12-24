use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use cielon_doc::{SessionCommandPayload, TranscriptWindow};
use cielon_proto::{
    AccessMode, Chat, ChatConfig, HarnessId, ReasoningLevel, RunRequest, SandboxLevel, Session, SessionStatus,
    Space, UserInputAnswer,
};

use crate::transcript::{RenderOptions, RenderedMessage, render_entries};
use crate::cielon::{Delegation, HarnessInfo, TranscriptFollow, TurnOutcome, Zeron, session_for, short};

mod commands;
mod delegation;
mod mcp_servers;
mod multiplayer;
mod navigator;
mod plugins;
mod themes;
pub use plugins::ListedTool;
pub(crate) use plugins::is_plugin_tool_name;

const MAX_BATCH: usize = 32;
const CLOUD_HARNESSES: &[HarnessId] = &[
    HarnessId::ClaudeCode,
    HarnessId::Codex,
    HarnessId::Cursor,
    HarnessId::Devin,
    HarnessId::Grok,
    HarnessId::Hermes,
    HarnessId::Fx,
    HarnessId::Pi,
    HarnessId::Opencode,
    HarnessId::Antigravity,
    HarnessId::Muse,
];
const DEFAULT_WAIT: Duration = Duration::from_secs(600);
const ONLINE_SECS: i64 = 70;
const MAX_WAIT: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

pub enum ToolOutcome {
    Value(Value),
    Raw(crate::pool::PooledCallResult),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuthenticatedToolDispatch {
    pub server: String,
    pub tool: String,
    pub badge: Option<Value>,
    pub from_cli: bool,
    pub peer_pid: Option<u32>,
    pub grant_id: Option<u64>,
    pub exec_doc_id: Option<String>,
    pub execution_key: Option<String>,
}

pub type ToolDispatchObserver = Arc<dyn Fn(&str, AuthenticatedToolDispatch) + Send + Sync>;

pub type BlockingWaitObserver = Arc<dyn Fn(&str, u64, bool) + Send + Sync>;

static NEXT_WAIT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

struct BlockingWaitGuard {
    observer: Option<BlockingWaitObserver>,
    chat_id: String,
    wait_id: u64,
}

impl Drop for BlockingWaitGuard {
    fn drop(&mut self) {
        if let Some(obs) = &self.observer {
            obs(&self.chat_id, self.wait_id, false);
        }
    }
}

pub(crate) fn enrich_tool_schema(mut tool_json: Value) -> Value {
    if tool_json.get("name").and_then(Value::as_str) == Some(SHOW_VISUAL)
        && let Some(obj) = tool_json.as_object_mut()
    {
        obj.insert("guide".into(), Value::String(SHOW_VISUAL_GUIDE.to_owned()));
    }
    tool_json
}

pub struct Tools {
    zeron: Arc<Zeron>,
    pool: Option<Arc<dyn crate::pool::ExternalMcpPool>>,
    revocation: std::sync::OnceLock<Arc<crate::pool::GrantRevocation>>,
    grant_id: std::sync::OnceLock<u64>,
    exec_target: std::sync::OnceLock<(String, String)>,
    dispatch_gates: std::sync::OnceLock<(Arc<std::sync::Mutex<bool>>, Arc<std::sync::Mutex<bool>>)>,
    wait_observer: Option<BlockingWaitObserver>,
    dispatch_observer: Option<ToolDispatchObserver>,
    pending_turns: tokio::sync::Mutex<HashMap<String, Arc<PendingTurn>>>,
    board_locks: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    plugins: plugins::PluginState,
    command_state: commands::CommandState,
}

fn chat_key_schema(extra: Value) -> Value {
    let mut properties = json!({
        "chat": {
            "type": "string",
            "description": "Chat id, unique id prefix, or exact title."
        }
    });
    if let (Some(base), Some(more)) = (properties.as_object_mut(), extra.as_object()) {
        for (k, v) in more {
            base.insert(k.clone(), v.clone());
        }
    }
    json!({ "type": "object", "properties": properties, "required": ["chat"] })
}

const DEVICE_STATS: &str = "device_stats";

fn device_schema() -> Value {
    json!({ "type": "string", "description": "Host device id or exact name. Omit for the local engine." })
}

fn catalog() -> Vec<ToolDef> {
    let mut tools = vec![
        ToolDef {
            name: "whoami",
            description: "Which chat and device this server speaks for, plus the engine's workspace mode. Call this first when you need to know your own chat id.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: "list_devices",
            description: "Devices in this workspace (the local engine's device is flagged). Chats and projects are hosted on a device. `online`: seen in the last 70 s (always true for this one); run_command reaches any online device.",
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolDef {
            name: DEVICE_STATS,
            description: "One device's machine stats, asked live of that device (local when omitted): OS (name, version, kernel, architecture), CPU (model, physical and logical cores), memory (total and available bytes), storage (the volumes holding Cielon's data and the home folder, plus every local volume: mount point, filesystem, total/available/used bytes), GPU names where the platform says them cheaply, uptime, load average (Unix), battery, and the Cielon engine version. Any field is null when that machine can't say. Another device answers within about 5 s, or the error says it's offline (with when it was last seen) or its Cielon is too old. Reports are cached for 5 s.",
            input_schema: json!({ "type": "object", "properties": { "device": device_schema() } }),
        },
        ToolDef {
            name: "list_projects",
            description: "Projects: folders on specific devices. Filter by device (id or name); omit for all projects. Use ids when names or paths repeat.",
            input_schema: json!({ "type": "object", "properties": { "device": device_schema() } }),
        },
        ToolDef {
            name: "list_harnesses",
            description: "Agent harnesses (claude-code, codex, cursor, …) on the chosen device (local when omitted). `connected` = installed, enabled and not known to be signed out: those are the providers you can delegate to, whichever provider you are. `signedIn` is null when the login state is unknown.",
            input_schema: json!({ "type": "object", "properties": { "device": device_schema() } }),
        },
        ToolDef {
            name: "list_models",
            description: "Models a harness offers on the chosen device (local engine when omitted). Model ids are harness-specific strings; pass one to create_chat.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "harness": { "type": "string", "description": "Harness id, e.g. claude-code or codex." },
                    "device": device_schema()
                },
                "required": ["harness"]
            }),
        },
        ToolDef {
            name: "list_chats",
            description: "Chats with project, device, harness/model, sidebar status, and last activity. Status is working, waiting (its turn ended into waiting on work that wakes it: waitingOn says what), awaitingInput (needs input), completed (unseen result), errored, or idle. statusStale marks expired live reports; terminalActivity explains OSC 7501 reports. sessionStatus is native execution state. Newest activity first.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Only chats in this project (id, path, or name)." },
                    "device": { "type": "string", "description": "Only chats hosted on this device (id or name)." },
                    "include_archived": { "type": "boolean", "default": false },
                    "parent": { "type": "string", "description": "Only chats created by this chat (id, prefix, or title) — e.g. your own id to list the chats you spawned." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 50 }
                }
            }),
        },
        ToolDef {
            name: "get_chat",
            description: "One chat's metadata, live status, and any question its agent is currently blocked on.",
            input_schema: chat_key_schema(json!({})),
        },
        ToolDef {
            name: "create_chat",
            description: "Create a child of your chat to delegate work to (kind subagent, the default when you speak from a chat or pass parent: listed under that chat's Subagents and in its transcript's subagent block), a side chat (kind side: only when the person should treat it as a side conversation of their own), or a standalone session (kind chat, no parent). Any connected provider works (see list_harnesses), whichever provider you run on. Delegation is one level deep: a chat that has a parent cannot create chats. With cloud, the chat runs on a Cloud machine of its own (any built-in agent), from a Cloud chat or a project with a GitHub repository. Select a project and/or device; catalogs are validated on that host. Optionally send a first prompt and wait for the reply. For parallel delegation use create_chats, or launch with wait=false and wait only after all chats have started.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["subagent", "side", "chat"], "description": "subagent (default with a parent or origin chat): delegated work, listed under the parent's Subagents. side: a side conversation for the person, needs a parent or origin. chat: standalone, no parent allowed. Omitted: subagent with a parent/origin, chat otherwise." },
                    "project": { "type": "string", "description": "Project id, path, or name. Belongs to a specific device; when device is supplied, search only there. Optional." },
                    "device": { "type": "string", "description": "Host device (id or name). With project, it must own that project. Without either, use the local engine." },
                    "parent": { "type": "string", "description": "Parent chat to record (id, prefix, or title). Defaults to the chat you are speaking from." },
                    "harness": { "type": "string", "description": "Harness id (see list_harnesses with the chosen device). Prefers a connected provider, claude-code first." },
                    "model": { "type": "string", "description": "Model id from list_models on the chosen device. Omit to use this chat's model when the harness is the same and the device offers it, else the harness default." },
                    "reasoning": { "type": "string", "description": "Reasoning level the model supports (e.g. low, medium, high, max)." },
                    "sandbox": { "type": "string", "enum": ["read-only", "workspace-write", "danger-full-access"], "default": "workspace-write", "description": "Never wider than the sandbox of the chat you are speaking from: more is lowered to it (accessCapped)." },
                    "access": { "type": "string", "enum": ["supervised", "auto-accept-edits", "auto", "full-access"], "description": "What the agent may do without asking: supervised asks before commands and file changes, auto-accept-edits applies edits and asks before the rest, auto lets the agent's own reviewer (Claude Code's auto mode, Codex's auto-review) approve safe actions and ask about the rest, full-access asks nothing. Questions go to the person in the chat. Must be one of the harness's accessModes (list_harnesses). Defaults to the access of the chat you are speaking from, and never exceeds it: more is lowered to it (the reply's accessCapped says so)." },
                    "plan": { "type": "boolean", "default": false, "description": "Plan mode: explore and propose a plan before changing anything. Only for harnesses with supportsPlan." },
                    "title": { "type": "string", "description": "Sidebar title. Otherwise the engine titles it from the first exchange." },
                    "branch": { "type": "string", "description": "Branch label to record on the chat." },
                    "cwd": { "type": "string", "description": "Working directory override (an existing worktree path). Defaults to the project folder." },
                    "cloud": { "type": "boolean", "default": false, "description": "Run on a Cloud machine of its own (cloning the project's GitHub repository) instead of the project's device. From a Cloud chat, the child clones the same repository; without cloud it shares this machine, unless device or project names another of the person's devices." },
                    "task_id": { "type": "string", "description": "Navigator Mission Board task id to bind this worker to automatically." },
                    "role": { "type": "string", "description": "Worker role: built-in ('implementer', 'reviewer', 'scout', 'tester', 'integrator') or any custom role slug from the active Fleet Preset (e.g. 'ui-and-visual-specialist'). Scout and reviewer automatically clamp to read-only sandbox." },
                    "isolation": { "type": "string", "enum": ["auto", "shared", "worktree", "cloud", "remote"], "description": "Workspace isolation for Navigator workers. 'auto' shares the checkout for read-only/single writers and allocates a managed worktree when 2+ writers run concurrently." },
                    "reuse_worktree_of": { "type": "string", "description": "Mission task id whose worktree path and branch should be reused (ideal for Reviewers, Integrators, or rate-limit failover workers)." },
                    "sub_navigator": { "type": "boolean", "default": false, "description": "Create this worker as a nested sub-Navigator when max_depth >= 2 in Navigator settings." },
                    "prompt": { "type": "string", "description": "First message to send right away." },
                    "wait": { "type": "boolean", "default": false, "description": "With prompt: block until the first turn finishes and return the reply." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 600 }
                }
            }),
        },
        ToolDef {
            name: "read_chat",
            description: "Read a chat's transcript as plain messages (newest window by default). Tool calls are summarized one per line.",
            input_schema: chat_key_schema(json!({
                "limit": { "type": "integer", "minimum": 1, "maximum": 500, "default": 40, "description": "How many messages, counted from the newest." },
                "offset": { "type": "integer", "minimum": 0, "default": 0, "description": "Skip this many newest messages (paging backwards)." },
                "include_reasoning": { "type": "boolean", "default": false },
                "include_tools": { "type": "boolean", "default": true }
            })),
        },
        ToolDef {
            name: "send_message",
            description: "Send a message to a chat. Messages are attributed to your chat. mode 'auto' starts a turn when the chat is idle, steers a running turn through its live mailbox (at the next supported input boundary without interrupting the agent). Use mode 'queue' only to explicitly hold a message for later. With wait=true, blocks until the turn finishes and returns the assistant's reply. For parallel work use send_messages, or send to all chats with wait=false before waiting.",
            input_schema: chat_key_schema(json!({
                "text": { "type": "string" },
                "mode": { "type": "string", "enum": ["auto", "run", "steer", "queue"], "default": "auto" },
                "wait": { "type": "boolean", "default": false },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 600 }
            })),
        },
        ToolDef {
            name: "wait_for_turn",
            description: "Wait for completed, awaitingInput, interrupted, errored, or timedOut. Native pendingInput can be answered with respond_to_input; terminalActivity input must be handled in its terminal. Stale/offline activity is not completion. Returns assistant replies when available.",
            input_schema: chat_key_schema(json!({
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 3600, "default": 600 }
            })),
        },
        ToolDef {
            name: "interrupt_chat",
            description: "Stop the chat's running turn.",
            input_schema: chat_key_schema(json!({})),
        },
        ToolDef {
            name: "respond_to_input",
            description: "Answer a question the chat's agent is blocked on (see get_chat / wait_for_turn pendingInput). Labels are the option strings, or free text for open questions.",
            input_schema: chat_key_schema(json!({
                "request_id": { "type": "string", "description": "The pending request id. Defaults to the chat's current pending question." },
                "answers": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question_id": { "type": "string" },
                            "labels": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["question_id", "labels"]
                    }
                }
            })),
        },
        ToolDef {
            name: "archive_chat",
            description: "Archive a chat (hide it from the active sidebar list); pass archived=false to restore. Use it to tidy up chats you created.",
            input_schema: chat_key_schema(json!({
                "archived": { "type": "boolean", "default": true }
            })),
        },
    ];
    for (name, single, description) in [
        (
            "create_chats",
            "create_chat",
            "Create multiple chats concurrently: subagents of your chat by default, or side/standalone chats (kind per request, as create_chat). Put each chat's prompt in its request to start all work together. Prefer this for parallel delegation, including harnesses that execute tool calls sequentially. Each request has create_chat arguments; wait defaults to false. Results preserve request order and include per-request errors; successful requests are not rolled back.",
        ),
        (
            "send_messages",
            "send_message",
            "Send messages to multiple independent chats concurrently. Prefer this to delegate parallel work to existing chats. Each request has send_message arguments; wait defaults to false. If wait=true, requests still run concurrently. Results preserve request order and include per-request errors; successful sends are not rolled back. Do not include dependent messages to the same chat.",
        ),
    ] {
        let mut item_schema = tools
            .iter()
            .find(|tool| tool.name == single)
            .unwrap()
            .input_schema
            .clone();
        if let Some(props) = item_schema
            .get_mut("properties")
            .and_then(Value::as_object_mut)
        {
            for prop in props.values_mut() {
                if let Some(obj) = prop.as_object_mut() {
                    obj.remove("description");
                }
            }
        }
        tools.push(ToolDef {
            name, description,
            input_schema: json!({
                "type": "object",
                "properties": {"requests": {"type": "array", "minItems": 1, "maxItems": MAX_BATCH, "items": item_schema}},
                "required": ["requests"],
            }),
        });
    }
    tools.push(ToolDef {
        name: SHOW_VISUAL,
        description: SHOW_VISUAL_DESCRIPTION,
        input_schema: json!({
            "type": "object",
            "properties": {
                "guide": {
                    "type": "boolean",
                    "description": "Pass true on first use to return the full Luau UI, chart, canvas, 3D scene, shader, and theme-token API guide (script/title not needed)."
                },
                "script": {
                    "type": "string",
                    "description": "Luau visual script ending with `return function() return ui.column { ... } end`."
                },
                "title": { "type": "string", "description": "Short name for the visual." },
                "assets": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Optional asset map (name -> local path): glTF (.glb/.gltf), PNG/JPEG/WebP, Radiance .hdr; max 16 files, 8 MB each, 10 MB total."
                }
            }
        }),
    });
    tools.push(ToolDef {
        name: SHOW_IMAGE,
        description: SHOW_IMAGE_DESCRIPTION,
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "The image file on this machine, absolute or relative to your working directory."
                }
            },
            "required": ["path"]
        }),
    });
    tools.push(ToolDef {
        name: WAIT_ON_BACKGROUND,
        description: WAIT_ON_BACKGROUND_DESCRIPTION,
        input_schema: json!({
            "type": "object",
            "properties": {
                "task_ids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "maxItems": 20,
                    "description": "The background tasks' ids, as your tools reported them."
                },
                "waiting": {
                    "type": "boolean",
                    "description": "false takes the marks back. Default true."
                }
            },
            "required": ["task_ids"]
        }),
    });
    tools.extend(plugins::catalog());
    tools.extend(themes::catalog());
    tools.extend(commands::catalog());
    tools.extend(mcp_servers::catalog());
    tools.extend(multiplayer::catalog());
    tools.extend(navigator::catalog());
    tools
}

pub const CIELON_DISCOVER: &str = "cielon_discover";
pub const CIELON_CALL: &str = "cielon_call";
pub const ZERON_DISCOVER: &str = "zeron_discover";
pub const ZERON_CALL: &str = "zeron_call";

fn compact_bridge_catalog() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: CIELON_DISCOVER,
            description: "Discover Cielon tools (chats, devices, commands, visuals, themes, plugins) or connected external MCP server tools, or inspect one tool's full inputSchema. Pass `tool` (plus `server` for external MCP) for full schema; otherwise lists/searches compact summaries.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["cielon", "mcp"], "description": "Target catalog: cielon (default) or mcp (auto-selected when server is set)." },
                    "server": { "type": "string", "description": "External MCP server agentName or id." },
                    "search": { "type": "string", "description": "Case-insensitive filter over tool names and descriptions." },
                    "tool": { "type": "string", "description": "Return this tool's full description and inputSchema." },
                    "refresh": { "type": "boolean", "description": "Bypass cached external MCP tool list." }
                }
            }),
        },
        ToolDef {
            name: CIELON_CALL,
            description: "Call a Cielon tool or connected external MCP server tool. Use `cielon_discover` first if unsure of parameters.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["cielon", "mcp"], "description": "Target: cielon (default) or mcp (auto-selected when server is set)." },
                    "server": { "type": "string", "description": "External MCP server agentName or id (required for mcp)." },
                    "tool": { "type": "string", "description": "Tool name." },
                    "arguments": { "type": "object", "description": "Tool arguments object." }
                },
                "required": ["tool"]
            }),
        },
    ]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ZeronDiscoverArgs {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    search: Option<String>,
    #[serde(default)]
    tool: Option<String>,
    #[serde(default)]
    refresh: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ZeronCallArgs {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    server: Option<String>,
    tool: String,
    #[serde(default)]
    arguments: Value,
}

const SHOW_VISUAL: &str = "show_visual";

const SHOW_IMAGE: &str = "show_image";

const WAIT_ON_BACKGROUND: &str = "wait_on_background";

const WAIT_ON_BACKGROUND_DESCRIPTION: &str = "\
Say that you'll wait on background work you started, so this chat reads as waiting (not finished) \
after your turn ends, until that work ends and you're woken to carry on. Pass the ids your tools \
gave the background tasks (a background command says the id it runs under). Use it for work you'll \
come back to: a test run, a build, a long check. Never for something you leave running on purpose \
(a dev server, a file watcher): nothing is coming, and the chat would look busy. Background agents \
you started are waited on already. `waiting: false` takes a mark back. It doesn't stop or change \
the work. Refused where your runtime doesn't wake you when background work ends: wait for the work \
inside your turn instead.";

const SHOW_IMAGE_DESCRIPTION: &str = "\
Show an image file (a screenshot, a rendered chart or diagram, a photo) inline in this chat, above \
your final text reply; call it before writing that reply, once per image, in the order they should \
appear. PNG, JPEG, WebP, or GIF, at most 10 MB and 4096 pixels on a side. Cielon copies the file \
into the chat, so it stays visible after the file changes or is deleted. The reader \
already sees the image, so the reply should not announce or describe it: add only what the image \
doesn't show.";

const SHOW_VISUAL_DESCRIPTION: &str = "\
Show an interactive Luau visual (chart, table, dashboard, diagram, 2D canvas, 3D scene, or GPU shader) \
inline in this chat above your final reply; call before writing that reply and don't restate it there. \
For a plain image file use show_image. Call with `guide: true` (or run `cielon tool schema show_visual`) \
on first use to read the full Luau API, theme tokens, and style rules; otherwise pass `script` and `title`.";

pub(crate) const SHOW_VISUAL_GUIDE: &str = "\
Show an interactive visual (chart, table, dashboard, diagram, simulation, 3D view) inline in this \
chat, above your final text reply; call it before writing that reply. Use it when a visual says more \
than prose. The reader already sees it, so the reply should not announce, locate, or restate it: add \
only what the visual doesn't say. To show an image file as it is (a screenshot, a photo), use \
show_image instead.\n\
\n\
A visual is a Luau script (Lua 5.1 plus `+=`, `continue`, and `if` expressions). Cielon runs it in a \
sandbox (no I/O or network; math.random is seeded, so data is the same on every render) and renders \
what it returns with Cielon's own native interface. Build data and state at the top level, then return \
a view function. Cielon calls the view again after every handler, so handlers just assign to state:\n\
\n\
local s = ui.state { metric = \"p95\" }\n\
local data = { { region = \"us-east\", p95 = 182, p99 = 240 }, { region = \"eu-west\", p95 = 140, p99 = 210 } }\n\
return function()\n\
  return ui.column { gap = 16,\n\
    ui.text { \"Latency by region\", size = \"lg\", weight = 600 },\n\
    ui.tabs { options = { \"p95\", \"p99\" }, value = s.metric, on_change = function(v) s.metric = v end },\n\
    ui.chart { type = \"bar\", height = 220, unit = \"ms\",\n\
      x = ui.map(data, function(d) return d.region end),\n\
      series = { { name = s.metric, values = ui.map(data, function(d) return d[s.metric] end) } } },\n\
  }\n\
end\n\
\n\
Cielon runs the script before showing it (setup, render, every draw, and each tab, toggle, slider, and \
button once) and returns the first error with its line; fix it and call again.\n\
\n\
Nodes are props tables: children are the array part, strings are plain text, nil and false children \
are skipped, and lists of nodes flatten (so ui.map results can be children). Unknown props are errors.\n\
- ui.column { gap = 8, align = \"start|center|end\", ... }, ui.row { gap = 12, align, justify = \
\"start|center|end|between\", wrap = true, ... }, ui.grid { columns = 3, gap = 16, ... }. Any node \
takes width = px or grow = true inside a row (sliders, charts, tables, canvases, and scenes fill a \
row's spare width by default), and key = \"name\" to keep its hover or camera when the tree changes \
shape. A row or column with on_click = function() end is clickable; hover = true gives \
it the hover wash.\n\
- ui.text { \"plain \", ui.span { \"bold\", weight = 600, color = \"accent\", mono = true }, size = \
\"xs|sm|body|lg|xl|2xl\", weight = 400-700, color, mono, italic, align, truncate }, or ui.text \"string\".\n\
- ui.stat { value = \"182 ms\", label = \"p95 latency\", delta = \"-12%\", tone = \"success\" }: a headline \
figure over a muted label; tone colors the delta.\n\
- ui.table { columns = { \"Region\", { label = \"p95\", align = \"end\" } }, rows = { { \"us-east\", 182 }, \
... } }: laid out like a markdown table (bold header, hairline row rules), numbers right-aligned; cells \
are strings, numbers, or nodes.\n\
- ui.chart { type = \"bar|line|area|scatter\", height = 220, x = { labels }, series = { { name, values = \
{ ... }, color } }, stacked, horizontal (bar), min, max, unit = \"ms\", prefix = \"$\", decimals, legend }. \
Scatter series take points = { { x, y }, ... } (x_unit, x_decimals). Axes, gridlines, the legend, and a \
hover readout are built in.\n\
- ui.rule {} is a hairline divider; ui.space { size = 16 }; ui.link { label, url = \"https://...\" } \
opens like a chat link.\n\
- Controls: ui.tabs { options = { ... }, value, on_change = function(option) end }, ui.toggle { label, \
value = bool, on_change = function(on) end }, ui.slider { label, value, min, max, step, unit, on_change \
= function(n) end }, ui.button { label, on_click = function() end, primary = bool }.\n\
- ui.canvas { height = 240, draw = function(g, w, h, t) ... end, animate = bool, on_click = \
function(x, y) end }: 2D drawing in pixels, origin top-left, w = the reply column's width. \
g:line(x1, y1, x2, y2, { color, width, dash }), g:polyline(pts, { color, width }), g:polygon(pts, \
{ fill, stroke, width }), g:rect(x, y, w, h, { fill, stroke, radius }), g:circle(x, y, r, { fill, \
stroke }), g:arc(x, y, r, a0, a1, { color } or { fill, inner = radius } for pie and donut sectors; \
radians clockwise from 3 o'clock), g:text(x, y, str, { size, color, weight, align = \
\"start|center|end\", baseline = \"top|middle|bottom\", mono }). pts are { x1, y1, x2, y2, ... } or \
{ { x, y }, ... }. g.pointer is { x, y, down } while the pointer is over the canvas (draw hover \
effects with it); t is seconds, and animate = true redraws every frame while visible.\n\
- ui.scene { height = 320, draw = function(s, t) ... end, orbit = true, spin = 0.3 (turntable \
radians per second), camera = { yaw = 0.6, pitch = 0.45, zoom = 1 }, animate = bool }: real 3D, y up, \
rendered on the GPU with depth, soft shadows from a key light, and bloom. Cielon frames the camera on \
your geometry and the reader drags to orbit. Solids (box, sphere, cylinder, surface, mesh) take \
material props: roughness (0 mirror to 1 matte), metal (0-1), glow (emits its color and blooms; \
use for lamps, beams, highlights), glass = true (refracts what's behind it; ior = 1.5, dispersion \
= 0-1 splits it into a rainbow, as a prism does). Build real forms from several primitives (legs, \
tops, rims), not single boxes, and give materials so surfaces read as wood, metal, or glass. s:box { at = { x, y, z }, size = { w, h, d } or n, color }, s:sphere { at, radius, color }, \
s:cylinder { at (base center), radius, height, color }, s:surface { x = { min, max }, z = { min, max }, \
f = function(x, z) return y end or values = { { ... } }, detail = 32, colors = { \"chart1\", \"chart3\" } \
(a ramp by height), wire = bool }, s:mesh { vertices = { { x, y, z }, ... }, faces = { { 1, 2, 3 }, ... }, \
color }, s:line(a, b, { color, width }), s:path(points, { color, width }), s:point(at, { radius, \
color, hint = \"shown on hover\" }), s:label(at, text, { color, size }), s:grid { size = 10, step = 1 }, \
s:axes { size = 1, labels = { \"x\", \"y\", \"z\" } }. Physical colors may be \"#rrggbb\" in scenes \
(a material's own color: gold, glass, wood), and only there.\n\
- Assets: pass real files in show_visual's assets (name -> path) and scripts use them by name. \
s:model { asset = \"prism.glb\", at, rotate = { x, y, z } degrees, scale, fit = 2 (center it and size \
its longest side), color and material props override the model's own } draws a glTF model with its \
materials and textures. Solids take texture = \"wood.jpg\" (multiplied by color; mesh takes uvs = { { u, v \
}, ... } per vertex). s:environment { asset = \"studio.hdr\", intensity = 1, background = false } lights \
the scene from an equirectangular image (an HDR is best) that metal and glass reflect and glass bends; \
background = true also draws it behind the scene. s:sprite { at, size = 48 (pixels), color, glow = 1, \
asset = \"flare.png\" } adds a camera-facing light (a flare or glint; a soft round glow without an \
asset) that blooms. ui.shader takes textures = { \"rock.jpg\", ... } as iTexture0-iTexture3 \
(repeating, mipmapped). Find or make assets with your own tools (download, convert KTX2 or EXR to PNG \
or HDR) before calling.\n\
- ui.shader { height = 360, code = [[ GLSL ]], buffers = { [[ GLSL ]], ... }, inputs = { speed = \
s.speed }, blend = \"alpha|light|opaque\", bloom = 0-3, orbit = bool, spin, camera = { yaw, pitch, \
zoom }, animate = true }: GPU shaders for what geometry can't express: raymarched SDFs and \
fractals, light and optics (beams, refraction, dispersion), volumes, fluids, particles, generative \
art. Write each pass as on Shadertoy: void mainImage(out vec4 fragColor, in vec2 fragCoord), with \
iResolution (vec3: width and height in pixels, then the display's pixel density), iTime, \
iTimeDelta, iFrame, iMouse (pixels from the bottom-left; xy where the pointer is, zw where it went \
down while it's held, negative otherwise), iCamera (vec4 yaw, pitch, zoom, 0; orbit = true lets the reader drag \
it), every inputs name as a float (bind them to state so sliders and toggles drive the shader), \
iNoise (a tiling 256x256 random RGBA texture), and iChannel0-iChannel3 with iChannelResolution: \
buffers run first, in order, each into a float texture that every pass reads as iChannel<i> (an \
earlier buffer's current frame; a buffer's own previous frame), for multi-pass work like blur, \
trails, accumulation, and simulation. The shader sits on the chat, never in a box: don't paint a \
background, vignette, or floor color. By default (blend = \"light\") the output is emitted light: \
brightness is opacity and black is clear, right for beams, glows, sparks, and light through glass. \
For solid shaded objects (fractals, SDF bodies) set blend = \"alpha\" and write alpha 0 where the ray \
misses. bloom = 0.6-1.5 adds a soft glow around bright light. \
The width varies with the reader (a phone is about 350px wide, often narrower than the shader is \
tall): scale the scene by min(iResolution.x, iResolution.y), not one axis, and keep the subject \
centered with room on both sides, so it fits and stays centered at any aspect. \
GLSL errors come back with the pass and line number.\n\
- Helpers: ui.scale(d0, d1, r0, r1) returns a mapping function; ui.ticks(lo, hi, n); ui.fmt(n, { unit, \
prefix, decimals }) groups digits; ui.map(list, function(v, i) end); ui.range(a, b, step); ui.clamp; \
ui.lerp; ui.series(i) is \"chart<i>\"; ui.color(token, alpha); ui.mix(a, b, t). print(...) output comes \
back to you.\n\
\n\
Colors are theme tokens, never hex or color names (except scene materials): text; muted (labels, axes, captions); faint \
(tertiary notes); accent (the one thing to notice); on-accent (text on an accent mark); success, \
warning, danger (status only); border (hairlines, gridlines); chart1, chart2, chart3, chart4, \
chart5, chart6 (series, in order; \
chart1 is the accent). They follow the reader's theme, light or dark, on frosted glass or an opaque \
surface, so never assume a background color.\n\
\n\
Hover must not move the page. A visual sits in a transcript, so anything you show only while the \
pointer is on something (a custom readout, a detail line, a hint, a row's or canvas's hover state) must \
not change the visual's height, or everything under it jumps as the pointer crosses it. Reserve its \
space at rest (a placeholder or an empty line of the same height, e.g. ui.text { s.picked or \" \" }), \
or draw it where it takes no layout space (inside a ui.canvas with g.pointer, or a scene point's hint). \
Don't add or remove nodes, or lengthen text onto another line, on hover. ui.chart's hover readout \
never changes the chart's height.\n\
\n\
Style, enforced: layout nodes have no fill, border, shadow, padding, or font props. A visual is part \
of the reply, not a widget, so lay content directly on the chat with type, spacing, and alignment: no \
cards, tiles, boxed panels, banners, or canvas backgrounds. Stats are a row of plain ui.stat figures; \
a chart is a plain heading, then the chart; separate sections with gap or one ui.rule. Text renders \
in Cielon's interface font at the reader's text size: body for most text, sm and xs for labels and \
notes, lg and xl for headings, 2xl for a headline figure. The width is the reply column (about 720px, \
as narrow as 360px), so lay out fluidly with grow, wrap, and grid, and give charts, canvases, and \
scenes heights of 160-420px.";

fn open_confined_file_sync(
    raw: &str,
    cwd: Option<&str>,
    max_bytes: usize,
    too_large_msg: &str,
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    let base = cwd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("can't read {raw}: working directory is not set"))?;
    let canonical_base = std::fs::canonicalize(base)
        .with_context(|| format!("can't access working directory {base}"))?;
    let candidate = {
        let p = std::path::Path::new(raw);
        if p.is_relative() {
            canonical_base.join(p)
        } else {
            p.to_path_buf()
        }
    };
    let canonical_target =
        std::fs::canonicalize(&candidate).with_context(|| format!("can't read {raw}"))?;
    let relative = canonical_target
        .strip_prefix(&canonical_base)
        .map_err(|_| anyhow::anyhow!("{raw} is outside the workspace directory"))?;
    anyhow::ensure!(!relative.as_os_str().is_empty(), "{raw} is not a file");

    let file = open_relative_nofollow(&canonical_base, relative)
        .with_context(|| format!("can't read {raw}"))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("can't read {raw}"))?;
    anyhow::ensure!(metadata.is_file(), "{raw} is not a file");
    if metadata.len() > max_bytes as u64 {
        anyhow::bail!("{too_large_msg}");
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("can't read {raw}"))?;
    if bytes.len() > max_bytes {
        anyhow::bail!("{too_large_msg}");
    }
    #[cfg(not(unix))]
    {
        let after =
            std::fs::canonicalize(&candidate).with_context(|| format!("can't read {raw}"))?;
        anyhow::ensure!(after == canonical_target, "{raw} changed while being read");
    }
    Ok(bytes)
}

#[cfg(unix)]
fn open_relative_nofollow(
    canonical_base: &std::path::Path,
    relative: &std::path::Path,
) -> std::io::Result<std::fs::File> {
    use std::os::{
        fd::{AsRawFd as _, FromRawFd as _},
        unix::{ffi::OsStrExt as _, fs::OpenOptionsExt as _},
    };
    let mut dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(canonical_base)?;
    let components: Vec<_> = relative.components().collect();
    if components.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "empty relative path",
        ));
    }
    for (i, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid path component",
            ));
        };
        let c_name = std::ffi::CString::new(name.as_bytes()).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path")
        })?;
        let is_last = i + 1 == components.len();
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | if is_last {
                libc::O_NONBLOCK
            } else {
                libc::O_DIRECTORY
            };
        let fd = unsafe { libc::openat(dir.as_raw_fd(), c_name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        dir = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    Ok(dir)
}

#[cfg(not(unix))]
fn open_relative_nofollow(
    canonical_base: &std::path::Path,
    relative: &std::path::Path,
) -> std::io::Result<std::fs::File> {
    std::fs::File::open(canonical_base.join(relative))
}

async fn read_confined_file(
    raw: &str,
    cwd: Option<&str>,
    max_bytes: usize,
    too_large_msg: String,
) -> anyhow::Result<Vec<u8>> {
    let raw = raw.to_owned();
    let cwd = cwd.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        open_confined_file_sync(&raw, cwd.as_deref(), max_bytes, &too_large_msg)
    })
    .await
    .context("failed to read file")?
}

async fn read_visual_assets(
    assets: &std::collections::BTreeMap<String, String>,
    cwd: Option<&str>,
) -> anyhow::Result<serde_json::Map<String, Value>> {
    use base64::Engine as _;
    use cielon_proto::{
        VISUAL_MAX_ASSET_BYTES as MAX_ASSET_BYTES, VISUAL_MAX_ASSETS as MAX_ASSETS,
        VISUAL_MAX_TOTAL_ASSET_BYTES as MAX_TOTAL_ASSET_BYTES,
        valid_visual_asset_name as valid_name,
    };
    if assets.is_empty() {
        return Ok(serde_json::Map::new());
    }
    anyhow::ensure!(
        assets.len() <= MAX_ASSETS,
        "a visual takes at most {MAX_ASSETS} assets"
    );
    let mut out = serde_json::Map::new();
    let mut total = 0;
    let mut seen = std::collections::HashSet::new();
    for (name, path) in assets {
        anyhow::ensure!(
            valid_name(name),
            "asset name '{name}' must be a plain file name (letters, digits, '.', '-', '_')"
        );
        anyhow::ensure!(
            seen.insert(name.to_ascii_lowercase()),
            "asset names must differ by more than case ('{name}')"
        );
        let too_large = format!(
            "asset '{name}' is over {} MB",
            MAX_ASSET_BYTES / (1024 * 1024)
        );
        let bytes = read_confined_file(path, cwd, MAX_ASSET_BYTES, too_large)
            .await
            .map_err(|err| anyhow::anyhow!("asset '{name}': {err}"))?;
        total += bytes.len();
        anyhow::ensure!(
            total <= MAX_TOTAL_ASSET_BYTES,
            "a visual's assets total at most {} MB",
            MAX_TOTAL_ASSET_BYTES / (1024 * 1024)
        );
        out.insert(
            name.clone(),
            Value::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
        );
    }
    Ok(out)
}

async fn read_image(path: &str, cwd: Option<&str>) -> anyhow::Result<Vec<u8>> {
    use cielon_proto::IMAGE_MAX_BYTES;
    let too_large = format!("{path} is over {} MB", IMAGE_MAX_BYTES / (1024 * 1024));
    read_confined_file(path, cwd, IMAGE_MAX_BYTES, too_large).await
}

#[derive(Deserialize)]
struct ShowImageArgs {
    path: String,
}

#[derive(Deserialize)]
struct WaitOnBackgroundArgs {
    task_ids: Vec<String>,
    #[serde(default)]
    waiting: Option<bool>,
}

#[derive(Deserialize)]
struct ShowVisualArgs {
    #[serde(default)]
    guide: bool,
    #[serde(default)]
    script: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    assets: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct BatchArgs {
    requests: Vec<Value>,
}

#[derive(Deserialize)]
struct ChatArgs {
    chat: String,
}

#[derive(Deserialize)]
struct ListModelsArgs {
    harness: String,
    device: Option<String>,
}

#[derive(Deserialize, Default)]
struct ListChatsArgs {
    project: Option<String>,
    device: Option<String>,
    #[serde(default)]
    include_archived: bool,
    parent: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum ChatKind {
    Chat,
    Side,
    Subagent,
}

#[derive(Deserialize, Default)]
struct DeviceArgs {
    device: Option<String>,
}

#[derive(Clone, Default)]
struct TurnStart {
    after_message: Option<String>,
}

impl TurnStart {
    fn window(&self) -> TranscriptWindow {
        match &self.after_message {
            Some(id) => TranscriptWindow::after(id.clone(), REPLIES_WINDOW),
            None => TranscriptWindow::tail(REPLIES_WINDOW),
        }
    }
}

const REPLIES_WINDOW: usize = 500;
const FOLLOW_GRACE: Duration = Duration::from_secs(30);

struct Delivered {
    receipt: Value,
    message_id: String,
}

#[derive(Clone)]
struct PendingTurn {
    baseline: Option<Session>,
    start: TurnStart,
}

#[derive(Deserialize, Default)]
struct CreateChatArgs {
    kind: Option<ChatKind>,
    project: Option<String>,
    device: Option<String>,
    parent: Option<String>,
    harness: Option<String>,
    model: Option<String>,
    reasoning: Option<String>,
    sandbox: Option<String>,
    access: Option<String>,
    #[serde(default)]
    plan: bool,
    title: Option<String>,
    branch: Option<String>,
    cwd: Option<String>,
    #[serde(default)]
    cloud: Option<bool>,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    isolation: Option<cielon_proto::TaskIsolation>,
    #[serde(default)]
    reuse_worktree_of: Option<String>,
    #[serde(default)]
    sub_navigator: bool,
    prompt: Option<String>,
    #[serde(default)]
    wait: bool,
    mode: Option<delegation::Mode>,
    #[serde(default)]
    wake: delegation::Wake,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct ReadChatArgs {
    chat: String,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    include_reasoning: bool,
    include_tools: Option<bool>,
}

#[derive(Deserialize)]
struct SendArgs {
    chat: String,
    #[serde(alias = "message", alias = "prompt")]
    text: String,
    mode: Option<String>,
    #[serde(default)]
    wait: bool,
    #[serde(default)]
    wake: delegation::Wake,
    #[serde(default)]
    peer: bool,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct WaitArgs {
    chat: String,
    timeout_secs: Option<u64>,
}

#[derive(Deserialize)]
struct ActArgs {
    chat: String,
    #[serde(default)]
    peer: bool,
}

#[derive(Deserialize)]
struct ArchiveArgs {
    chat: String,
    archived: Option<bool>,
    #[serde(default)]
    peer: bool,
}

#[derive(Deserialize)]
struct RespondArgs {
    chat: String,
    request_id: Option<String>,
    #[serde(default)]
    answers: Vec<AnswerArg>,
    #[serde(default)]
    peer: bool,
}

#[derive(Deserialize)]
struct AnswerArg {
    question_id: String,
    labels: Vec<String>,
}

fn parse<T: serde::de::DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("invalid arguments: {e}"))
}

fn wait_duration(secs: Option<u64>) -> Duration {
    secs.map(Duration::from_secs)
        .unwrap_or(DEFAULT_WAIT)
        .min(MAX_WAIT)
}

#[cfg(test)]
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

fn parse_enum<T: serde::de::DeserializeOwned>(what: &str, raw: &str) -> Result<T, String> {
    serde_json::from_value(Value::String(raw.trim().to_owned()))
        .map_err(|_| format!("unknown {what}: {raw:?}"))
}

fn status_of(session: Option<&Session>) -> (String, Option<i64>) {
    let Some(session) = session else {
        return ("idle".into(), None);
    };
    let age = chrono::Utc::now() - session.updated_at;
    let label = match cielon_proto::view::effective_indicator(Some(session), chrono::Utc::now()) {
        cielon_proto::view::Indicator::Working => "working",
        cielon_proto::view::Indicator::AwaitingInput => "awaitingInput",
        cielon_proto::view::Indicator::Errored => "errored",
        cielon_proto::view::Indicator::None => "idle",
    };
    (label.into(), Some(age.num_seconds().max(0)))
}

fn summarize_chat(chat: &Chat, spaces: &[Space], sessions: &[Session]) -> Value {
    let space = chat
        .space_id
        .as_deref()
        .and_then(|id| spaces.iter().find(|s| s.id == id));
    let session = session_for(sessions, chat);
    let (_, status_age) = status_of(session.as_ref());
    let now = chrono::Utc::now();
    let status = cielon_proto::view::display_status(chat, session.as_ref(), now);
    json!({
        "id": chat.id,
        "title": chat.title,
        "project": space.map(|s| json!({
            "id": s.id,
            "name": s.display_name(),
            "path": s.path,
        })),
        "deviceId": chat.device_id,
        "cwd": chat.cwd.clone().or_else(|| space.map(|s| s.path.clone())),
        "branch": chat.branch,
        "harness": chat.config.as_ref().map(|c| c.harness),
        "model": chat.config.as_ref().and_then(|c| c.model.clone()),
        "reasoning": chat.config.as_ref().and_then(|c| c.reasoning),
        "archived": chat.archived,
        "parentChatId": chat.parent_chat_id,
        "childKind": chat.child_kind,
        "status": status,
        "sessionStatus": session.as_ref().map(|s| s.status),
        "statusStale": session.as_ref().is_some_and(|s| cielon_proto::view::session_stale(s, now)),
        "lastTurnOutcome": session.as_ref().and_then(|s| s.last_turn_outcome),
        "terminalActivity": session.as_ref().and_then(|s| s.terminal_activity.as_ref()),
        "waitingOn": cielon_proto::view::waiting(session.as_ref(), now).map(|w| &w.on),
        "statusAgeSecs": status_age,
        "lastMessageAt": chat.last_message_at,
        "lastMessagePreview": chat.last_message_preview,
        "createdAt": chat.created_at,
    })
}

fn paths_refer_to_same_checkout(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => navigator::canonical_paths_same_checkout(&ca, &cb, false),
        _ => false,
    }
}

/// Returns true only when `candidate` is a non-empty checkout path distinct from every
/// Navigator/parent `cwd` (exact and canonicalized comparison).
fn is_distinct_worktree_path(candidate: &str, nav_cwds: &[&str]) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    let path = std::path::Path::new(trimmed);
    !nav_cwds
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .any(|nav| paths_refer_to_same_checkout(path, std::path::Path::new(nav)))
}

fn resolve_delivery_mode(
    mode: &str,
    session: Option<&Session>,
    chat_id: &str,
) -> anyhow::Result<&'static str> {
    let live = session.map(|s| s.status).unwrap_or(SessionStatus::Idle);
    match mode {
        "auto" => match live {
            SessionStatus::Idle | SessionStatus::Errored => Ok("run"),
            SessionStatus::Working => Ok("steer"),
            SessionStatus::AwaitingInput => anyhow::bail!(
                "chat {} is waiting for an answer; use respond_to_input (or mode 'queue' to hold this message for after the turn)",
                short(chat_id)
            ),
        },
        "run" => Ok("run"),
        "steer" => match live {
            SessionStatus::Working => Ok("steer"),
            SessionStatus::Idle | SessionStatus::Errored => Ok("run"),
            SessionStatus::AwaitingInput => Ok("queue"),
        },
        "queue" => Ok("queue"),
        other => anyhow::bail!("unknown mode {other:?}; expected auto, run, steer, or queue"),
    }
}

impl Tools {
    pub fn new(zeron: Arc<Zeron>) -> Self {
        Self::with_pool(zeron, None)
    }

    pub fn with_pool(
        zeron: Arc<Zeron>,
        pool: Option<Arc<dyn crate::pool::ExternalMcpPool>>,
    ) -> Self {
        Self {
            zeron,
            pool,
            revocation: std::sync::OnceLock::new(),
            grant_id: std::sync::OnceLock::new(),
            exec_target: std::sync::OnceLock::new(),
            dispatch_gates: std::sync::OnceLock::new(),
            wait_observer: None,
            dispatch_observer: None,
            pending_turns: Default::default(),
            board_locks: Default::default(),
            plugins: Default::default(),
            command_state: Default::default(),
        }
    }

    pub(super) fn board_lock(&self, chat_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .board_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks
            .entry(chat_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn archive_rejected_chat(&self, chat_id: &str, reclaim_worktree_id: Option<&str>) {
        let mut op = json!({ "op": "setChatArchived", "chatId": chat_id, "archived": true });
        if let Some(wt_id) = reclaim_worktree_id {
            op["reclaimWorktreeId"] = json!(wt_id);
        }
        let _ = self.zeron.mutate(op).await;
    }

    pub(crate) fn attach_revocation(&self, revocation: Arc<crate::pool::GrantRevocation>) {
        let _ = self.revocation.set(revocation);
    }

    pub(crate) fn attach_grant_id(&self, id: u64) {
        let _ = self.grant_id.set(id);
    }

    pub(crate) fn attach_exec_target(&self, doc_id: String, execution_key: String) {
        let _ = self.exec_target.set((doc_id, execution_key));
    }

    pub(crate) fn attach_dispatch_gates(
        &self,
        run_gate: Arc<std::sync::Mutex<bool>>,
        grant_gate: Arc<std::sync::Mutex<bool>>,
    ) {
        let _ = self.dispatch_gates.set((run_gate, grant_gate));
    }

    pub(crate) fn session_scope(&self) -> crate::pool::SessionScope {
        match self.revocation.get() {
            Some(rev) => {
                crate::pool::SessionScope::from_origin_with_revocation(self.zeron.origin(), rev.clone())
            }
            None => crate::pool::SessionScope::from_origin(self.zeron.origin()),
        }
    }

    pub fn with_wait_observer(mut self, observer: BlockingWaitObserver) -> Self {
        self.wait_observer = Some(observer);
        self
    }

    pub fn with_dispatch_observer(mut self, observer: ToolDispatchObserver) -> Self {
        self.dispatch_observer = Some(observer);
        self
    }

    #[must_use]
    pub(crate) fn notify_authenticated_dispatch(
        &self,
        server: &str,
        tool: &str,
        badge: Option<Value>,
        from_cli: bool,
        peer_pid: Option<u32>,
    ) -> bool {
        let emit = || {
            if let Some(chat_id) = self.zeron.origin().chat_id.as_deref()
                && let Some(obs) = &self.dispatch_observer
            {
                let (exec_doc_id, execution_key) = match self.exec_target.get() {
                    Some((doc_id, key)) => (Some(doc_id.clone()), Some(key.clone())),
                    None => (None, None),
                };
                obs(
                    chat_id,
                    AuthenticatedToolDispatch {
                        server: server.to_owned(),
                        tool: tool.to_owned(),
                        badge,
                        from_cli,
                        peer_pid,
                        grant_id: self.grant_id.get().copied(),
                        exec_doc_id,
                        execution_key,
                    },
                );
            }
        };
        if let Some((run_gate, grant_gate)) = self.dispatch_gates.get() {
            let run_closed = run_gate.lock().unwrap_or_else(|e| e.into_inner());
            if *run_closed {
                return false;
            }
            if !Arc::ptr_eq(run_gate, grant_gate) {
                let grant_closed = grant_gate.lock().unwrap_or_else(|e| e.into_inner());
                if *grant_closed {
                    return false;
                }
                emit();
                return true;
            }
            emit();
            return true;
        }
        emit();
        true
    }

    fn enter_blocking_wait(&self) -> Option<BlockingWaitGuard> {
        let chat_id = self.zeron.origin().chat_id.as_deref()?;
        let obs = self.wait_observer.as_ref()?.clone();
        let wait_id = NEXT_WAIT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        obs(chat_id, wait_id, true);
        Some(BlockingWaitGuard {
            observer: Some(obs),
            chat_id: chat_id.to_owned(),
            wait_id,
        })
    }

    pub fn allows_external_pool_calls(&self) -> bool {
        self.zeron.origin().allows_external_pool_calls()
    }

    pub fn external_server_names(&self) -> Vec<String> {
        self.pool
            .as_ref()
            .map(|p| p.ready_server_names())
            .unwrap_or_default()
    }

    pub fn side_chats_only(&self) -> bool {
        self.zeron.origin().side_chats_only
    }

    pub fn delegation(&self) -> Delegation {
        let origin = self.zeron.origin();
        match origin.chat_id {
            Some(_) => origin.delegation,
            None => Delegation::Off,
        }
    }

    pub fn waits_on_background(&self) -> bool {
        let origin = self.zeron.origin();
        origin.chat_id.is_some() && origin.waits_on_background
    }

    pub fn list(&self) -> Vec<ToolDef> {
        let in_chat = self.zeron.origin().chat_id.is_some();
        let waits = self.waits_on_background();
        let has_pool = self.pool.is_some() && self.allows_external_pool_calls();
        let mut tools = catalog();
        delegation::adapt(&mut tools, self.delegation());
        tools
            .into_iter()
            .filter(|tool| match tool.name {
                SHOW_VISUAL | SHOW_IMAGE => in_chat,
                WAIT_ON_BACKGROUND => waits,
                mcp_servers::MCP_TOOLS | mcp_servers::MCP_CALL => has_pool,
                _ => true,
            })
            .collect()
    }

    pub fn is_compact_bridge(&self) -> bool {
        self.zeron.origin().compact_bridge
    }

    pub async fn list_for_mcp(&self, full_override: bool) -> Vec<ListedTool> {
        self.list_for_mcp_with_source(full_override, None)
            .await
            .unwrap_or_default()
    }

    pub(crate) async fn list_for_mcp_with_source(
        &self,
        full_override: bool,
        peer_pid: Option<u32>,
    ) -> Result<Vec<ListedTool>, String> {
        if full_override
            && !self.notify_authenticated_dispatch("cielon", "tool.list", None, true, peer_pid)
        {
            return Err("grant revoked".into());
        }
        if self.is_compact_bridge() && !full_override {
            return Ok(compact_bridge_catalog()
                .into_iter()
                .map(ListedTool::from)
                .collect());
        }
        Ok(self.list_all().await)
    }

    pub fn has(&self, name: &str) -> bool {
        matches!(name, CIELON_DISCOVER | CIELON_CALL | ZERON_DISCOVER | ZERON_CALL)
            || self.list().iter().any(|t| t.name == name)
    }

    pub async fn call_mcp(&self, name: &str, args: Value) -> Result<ToolOutcome, String> {
        self.call_mcp_with_source(name, args, false, None).await
    }

    pub(crate) async fn call_mcp_with_source(
        &self,
        name: &str,
        args: Value,
        from_cli: bool,
        peer_pid: Option<u32>,
    ) -> Result<ToolOutcome, String> {
        match name {
            mcp_servers::MCP_CALL => {
                let parsed: mcp_servers::McpCallArgs =
                    serde_json::from_value(if args.is_null() { json!({}) } else { args })
                        .map_err(|e| format!("invalid arguments: {e}"))?;
                if !self.notify_authenticated_dispatch(
                    &parsed.server,
                    &parsed.tool,
                    None,
                    from_cli,
                    peer_pid,
                ) {
                    return Err("grant revoked".into());
                }
                self.mcp_call_raw(parsed).await.map(ToolOutcome::Raw)
            }
            CIELON_CALL | ZERON_CALL => {
                Box::pin(self.zeron_call_outcome(args, from_cli, peer_pid)).await
            }
            _ => {
                let badge = cielon_proto::delegation::badge(&cielon_proto::ToolCall::Mcp {
                    server: "cielon".into(),
                    tool: name.to_owned(),
                    input: Some(args.clone()),
                });
                if !self.notify_authenticated_dispatch("cielon", name, badge, from_cli, peer_pid) {
                    return Err("grant revoked".into());
                }
                self.call(name, args).await.map(ToolOutcome::Value)
            }
        }
    }

    pub async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        let result = match name {
            CIELON_DISCOVER | ZERON_DISCOVER => return Box::pin(self.zeron_discover(args)).await,
            CIELON_CALL | ZERON_CALL => return Box::pin(self.zeron_call(args)).await,
            "whoami" => self.whoami().await,
            "list_devices" => self.list_devices().await,
            DEVICE_STATS => self.device_stats(parse(args)?).await,
            "list_projects" => self.list_projects(parse(args)?).await,
            "list_harnesses" => self.list_harnesses(parse(args)?).await,
            "list_models" => self.list_models(parse(args)?).await,
            "list_chats" => Box::pin(self.list_chats(parse(args)?)).await,
            "get_chat" => Box::pin(self.get_chat(parse(args)?)).await,
            "create_chat" => Box::pin(self.create_chat(parse(args)?, 0)).await,
            "create_chats" => Box::pin(self.batch(parse(args)?, true)).await,
            "send_messages" => Box::pin(self.batch(parse(args)?, false)).await,
            "read_chat" => self.read_chat(parse(args)?).await,
            "send_message" => Box::pin(self.send_message(parse(args)?, 0)).await,
            "wait_for_turn" => Box::pin(self.wait_for_turn(parse(args)?)).await,
            "interrupt_chat" => self.interrupt_chat(parse(args)?).await,
            "respond_to_input" => self.respond_to_input(parse(args)?).await,
            "archive_chat" => self.archive_chat(parse(args)?).await,
            delegation::TASK_STATUS if self.has(name) => self.task_status(parse(args)?).await,
            delegation::CANCEL_TASK if self.has(name) => self.cancel_task(parse(args)?).await,
            delegation::MESSAGE_NAVIGATOR if self.has(name) => {
                self.message_navigator(parse(args)?).await
            }
            SHOW_VISUAL => self.show_visual(parse(args)?).await,
            SHOW_IMAGE => self.show_image(parse(args)?).await,
            WAIT_ON_BACKGROUND => self.wait_on_background(parse(args)?).await,
            plugins::CREATE_PLUGIN => return self.create_plugin(args).await,
            plugins::LIST_PLUGINS => return self.list_plugins().await,
            plugins::DESCRIBE_ELEMENTS => return self.describe_elements().await,
            plugins::PLUGIN_STATUS => return self.plugin_status(args).await,
            plugins::INSTALL_PLUGIN => return self.install_plugin(args).await,
            plugins::UPDATE_PLUGIN => return self.update_plugin(args).await,
            plugins::EXPORT_PLUGIN => return self.export_plugin(args).await,
            plugins::LIST_TEMPLATES
            | plugins::CREATE_TEMPLATE
            | plugins::USE_TEMPLATE
            | plugins::TEMPLATE_STATUS
            | plugins::DELETE_TEMPLATE
            | plugins::DESCRIBE_APP => {
                return self.templates(name, args).await;
            }
            plugins::EXPORT_TEMPLATE | plugins::IMPORT_TEMPLATE => {
                return self.template_packages(name, args).await;
            }
            command if commands::NAMES.contains(&command) => {
                return self.commands(command, args).await;
            }
            theme if themes::NAMES.contains(&theme) => {
                return self.themes(theme, args).await;
            }
            tool if mcp_servers::NAMES.contains(&tool) => {
                return self.mcp_servers(tool, args).await;
            }
            tool if multiplayer::NAMES.contains(&tool) => {
                return self.multiplayer(tool, args).await;
            }
            tool if navigator::NAMES.contains(&tool) => {
                return self.navigator_tool(tool, args).await;
            }
            plugin if is_plugin_tool_name(plugin) => {
                return self.call_plugin_tool(plugin, args).await;
            }
            other => return Err(format!("unknown tool: {other}")),
        };
        result.map_err(|e| format!("{e:#}"))
    }

    async fn zeron_discover(&self, raw: Value) -> Result<Value, String> {
        let args: ZeronDiscoverArgs =
            serde_json::from_value(if raw.is_null() { json!({}) } else { raw })
                .map_err(|e| format!("invalid arguments: {e}"))?;
        let has_server = args
            .server
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let kind = match args.kind.as_deref().map(str::trim) {
            Some("mcp") => "mcp",
            Some("cielon" | "zeron") => "cielon",
            Some("") | None => {
                if has_server {
                    "mcp"
                } else {
                    "cielon"
                }
            }
            Some(other) => return Err(format!("unknown kind: {other:?} (expected \"cielon\" or \"mcp\")")),
        };
        if kind == "mcp" {
            return self
                .mcp_tools(mcp_servers::McpToolsArgs {
                    server: args.server,
                    search: args.search,
                    tool: args.tool,
                    refresh: args.refresh,
                })
                .await;
        }
        let all = self.list_all().await;
        if let Some(target) = args.tool.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            let found = all
                .iter()
                .find(|t| t.name == target)
                .or_else(|| all.iter().find(|t| t.name.eq_ignore_ascii_case(target)))
                .ok_or_else(|| format!("Cielon tool '{target}' not found"))?;
            let out = serde_json::to_value(found).map_err(|e| e.to_string())?;
            return Ok(enrich_tool_schema(out));
        }
        let needle = args
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let tools: Vec<Value> = all
            .iter()
            .filter_map(|t| {
                if matches!(t.name.as_str(), mcp_servers::MCP_TOOLS | mcp_servers::MCP_CALL) {
                    return None;
                }
                if let Some(ref q) = needle
                    && !t.name.to_ascii_lowercase().contains(q)
                    && !t.description.to_ascii_lowercase().contains(q)
                {
                    return None;
                }
                Some(json!({
                    "name": t.name,
                    "description": crate::pool::summarize_description(&t.description, 140),
                }))
            })
            .collect();
        let external_servers = if self.allows_external_pool_calls() {
            self.external_server_names()
        } else {
            Vec::new()
        };
        Ok(json!({
            "tools": tools,
            "externalServers": external_servers,
        }))
    }

    async fn zeron_call_outcome(
        &self,
        raw: Value,
        from_cli: bool,
        peer_pid: Option<u32>,
    ) -> Result<ToolOutcome, String> {
        let args: ZeronCallArgs =
            serde_json::from_value(if raw.is_null() { json!({}) } else { raw })
                .map_err(|e| format!("invalid arguments: {e}"))?;
        let tool = args.tool.trim().to_owned();
        if tool.is_empty() {
            return Err("`tool` is required".into());
        }
        let server = args
            .server
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let kind = match args.kind.as_deref().map(str::trim) {
            Some("mcp") => "mcp",
            Some("cielon" | "zeron") => "cielon",
            Some("") | None => {
                if server.is_some() {
                    "mcp"
                } else {
                    "cielon"
                }
            }
            Some(other) => return Err(format!("unknown kind: {other:?} (expected \"cielon\" or \"mcp\")")),
        };
        let arguments = if args.arguments.is_null() {
            json!({})
        } else {
            args.arguments
        };
        if kind == "mcp" {
            let server = server
                .ok_or_else(|| "calling an external MCP tool requires `server`".to_owned())?;
            if !self.notify_authenticated_dispatch(&server, &tool, None, from_cli, peer_pid) {
                return Err("grant revoked".into());
            }
            return self
                .mcp_call_raw(mcp_servers::McpCallArgs {
                    server,
                    tool,
                    arguments,
                })
                .await
                .map(ToolOutcome::Raw);
        }
        if matches!(tool.as_str(), CIELON_DISCOVER | CIELON_CALL | ZERON_DISCOVER | ZERON_CALL) {
            return Err(format!("call `{tool}` directly rather than recursively"));
        }
        if !self.has(&tool) && !is_plugin_tool_name(&tool) {
            return Err(format!("unknown Cielon tool: {tool}"));
        }
        Box::pin(self.call_mcp_with_source(&tool, arguments, from_cli, peer_pid)).await
    }

    async fn zeron_call(&self, raw: Value) -> Result<Value, String> {
        match Box::pin(self.zeron_call_outcome(raw, false, None)).await? {
            ToolOutcome::Value(v) => Ok(v),
            ToolOutcome::Raw(result) => {
                if result.is_error {
                    let text: Vec<&str> = result
                        .content
                        .iter()
                        .filter_map(|c| {
                            (c.get("type").and_then(Value::as_str) == Some("text"))
                                .then(|| c.get("text").and_then(Value::as_str))
                                .flatten()
                        })
                        .collect();
                    let message = if !text.is_empty() {
                        text.join("\n")
                    } else {
                        serde_json::to_string(&result.content)
                            .unwrap_or_else(|_| "MCP tool failed".into())
                    };
                    return Err(message);
                }
                serde_json::to_value(result).map_err(|e| e.to_string())
            }
        }
    }

    async fn batch(&self, args: BatchArgs, create: bool) -> anyhow::Result<Value> {
        anyhow::ensure!(
            (1..=MAX_BATCH).contains(&args.requests.len()),
            "requests must contain between 1 and {MAX_BATCH} items"
        );
        if create {
            let mut parsed: Vec<Result<CreateChatArgs, serde_json::Error>> = args
                .requests
                .into_iter()
                .map(serde_json::from_value)
                .collect();
            let origin_chat = if let Some(origin_id) = self.zeron.origin().chat_id.as_deref()
                && !cielon_proto::voice::is_orchestrator_chat(origin_id)
            {
                self.zeron.resolve_chat(origin_id).await.ok()
            } else {
                None
            };
            let origin_is_navigator = origin_chat.as_ref().is_some_and(Chat::is_navigator);
            let any_explicit_auto = parsed.iter().any(|r| {
                r.as_ref()
                    .ok()
                    .is_some_and(|a| a.isolation == Some(cielon_proto::TaskIsolation::Auto))
            });
            if origin_is_navigator || any_explicit_auto {
                let mut boards: std::collections::HashMap<
                    Option<String>,
                    Option<cielon_proto::MissionBoard>,
                > = std::collections::HashMap::new();
                for req in parsed.iter().filter_map(|r| r.as_ref().ok()) {
                    if req.task_id.is_none() {
                        continue;
                    }
                    let explicit_parent = req
                        .parent
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned);
                    if boards.contains_key(&explicit_parent) {
                        continue;
                    }
                    let board_id = match explicit_parent.as_deref() {
                        Some(key) => self.zeron.resolve_chat(key).await.ok().map(|c| c.id),
                        None => origin_chat.as_ref().map(|c| c.id.clone()),
                    };
                    let board = match board_id.as_deref() {
                        Some(id) => self.fetch_mission_board(id).await.ok().flatten(),
                        None => None,
                    };
                    boards.insert(explicit_parent, board);
                }
                let preset = if origin_is_navigator {
                    self.list_crew()
                        .await
                        .ok()
                        .and_then(|v| serde_json::from_value::<navigator::DispatchCrew>(v).ok())
                        .map(|c| c.preset)
                } else {
                    None
                };
                promote_batch_auto_writers(
                    &mut parsed,
                    origin_is_navigator,
                    &boards,
                    preset.as_ref(),
                );
            }
            let results = futures::future::join_all(parsed.into_iter().enumerate().map(
                |(index, parsed_args)| async move {
                    let result = match parsed_args {
                        Ok(args) => Box::pin(self.create_chat(args, index)).await,
                        Err(error) => Err(error.into()),
                    };
                    match result {
                        Ok(result) => json!({"index": index, "isError": false, "result": result}),
                        Err(error) => {
                            json!({"index": index, "isError": true, "error": error.to_string()})
                        }
                    }
                },
            ))
            .await;
            return Ok(json!({"results": results}));
        }
        let results = futures::future::join_all(args.requests.into_iter().enumerate().map(
            |(index, args)| async move {
                let result = match serde_json::from_value(args) {
                    Ok(args) => Box::pin(self.send_message(args, index)).await,
                    Err(error) => Err(error.into()),
                };
                match result {
                    Ok(result) => json!({"index": index, "isError": false, "result": result}),
                    Err(error) => {
                        json!({"index": index, "isError": true, "error": error.to_string()})
                    }
                }
            },
        ))
        .await;
        Ok(json!({"results": results}))
    }

    async fn whoami(&self) -> anyhow::Result<Value> {
        let origin = self.zeron.origin().clone();
        let local_device = self.zeron.local_device_id().await?;
        let engine = self.zeron.engine_info().await.unwrap_or(Value::Null);
        let chat = match origin.chat_id.as_deref() {
            Some(id) => match self.zeron.resolve_chat(id).await {
                Ok(chat) => {
                    let (spaces, sessions) =
                        tokio::try_join!(self.zeron.spaces(), self.zeron.sessions())?;
                    summarize_chat(&chat, &spaces, &sessions)
                }
                Err(_) => json!({ "id": id }),
            },
            None => Value::Null,
        };
        Ok(json!({
            "chat": chat,
            "originDeviceId": origin.device_id,
            "localDeviceId": local_device,
            "workspaceScope": engine.get("workspaceScope").cloned().unwrap_or(Value::Null),
            "note": if origin.chat_id.is_some() {
                "Messages you send are attributed to this chat; it cannot message itself."
            } else {
                "Not running inside a chat: messages are sent without attribution."
            },
        }))
    }

    async fn list_devices(&self) -> anyhow::Result<Value> {
        let (devices, local) =
            tokio::try_join!(self.zeron.devices(), self.zeron.local_device_id())?;
        let now = chrono::Utc::now();
        Ok(json!({
            "devices": devices.iter().map(|d| json!({
                "id": d.id,
                "name": d.name,
                "platform": d.platform,
                "local": d.id == local,
                "online": d.id == local
                    || d.last_seen_at.is_some_and(|at| now - at <= chrono::Duration::seconds(ONLINE_SECS)),
                "lastSeenAt": d.last_seen_at,
                "version": d.version,
            })).collect::<Vec<_>>()
        }))
    }

    async fn device_stats(&self, args: DeviceArgs) -> anyhow::Result<Value> {
        let (devices, local) =
            tokio::try_join!(self.zeron.devices(), self.zeron.local_device_id())?;
        let device = self.zeron.resolve_device_id(args.device.as_deref()).await?;
        let mut params = json!({});
        if device != local {
            params["targetDeviceId"] = json!(device);
        }
        let stats = match self
            .zeron
            .call_rpc(cielon_rpc::methods::DEVICE_STATS, params)
            .await
        {
            Ok(stats) => stats,
            Err(cielon_rpc::RpcError::UnknownMethod(_)) => anyhow::bail!(
                "This device's running Cielon is too old to report stats: update Cielon and restart it"
            ),
            Err(error) => anyhow::bail!("{error}"),
        };
        let name = devices.iter().find(|d| d.id == device).map(|d| d.name.clone());
        Ok(json!({
            "device": { "id": device, "name": name, "local": device == local },
            "stats": stats,
        }))
    }

    async fn list_projects(&self, args: DeviceArgs) -> anyhow::Result<Value> {
        let (mut spaces, devices) = tokio::try_join!(self.zeron.spaces(), self.zeron.devices())?;
        if let Some(device) = args.device.as_deref() {
            let device = self.zeron.resolve_device_id(Some(device)).await?;
            spaces.retain(|s| s.device_id == device);
        }
        let device_name = |id: &str| devices.iter().find(|d| d.id == id).map(|d| d.name.clone());
        Ok(json!({
            "projects": spaces.iter().map(|s| json!({
                "id": s.id,
                "name": s.display_name(),
                "path": s.path,
                "deviceId": s.device_id,
                "deviceName": device_name(&s.device_id),
                "git": s.git_detected,
            })).collect::<Vec<_>>()
        }))
    }

    async fn list_harnesses(&self, args: DeviceArgs) -> anyhow::Result<Value> {
        let device = match args.device.as_deref() {
            Some(key) => Some(self.zeron.resolve_device_id(Some(key)).await?),
            None => None,
        };
        let harnesses = self.zeron.harnesses_on(device.as_deref()).await?;
        Ok(json!({
            "harnesses": harnesses.iter().map(|h| json!({
                "id": h.id,
                "name": h.name,
                "available": h.available(),
                "connected": h.connected(),
                "signedIn": h.signed_in,
                "installed": h.installed,
                "steersMidTurn": h.steers_mid_turn(),
                "reasoningLevels": h.reasoning_levels,
                "accessModes": h.access_modes,
                "supportsPlan": h.supports_plan,
            })).collect::<Vec<_>>()
        }))
    }

    async fn list_models(&self, args: ListModelsArgs) -> anyhow::Result<Value> {
        let harness: HarnessId =
            parse_enum("harness", &args.harness).map_err(anyhow::Error::msg)?;
        let device = match args.device.as_deref() {
            Some(key) => Some(self.zeron.resolve_device_id(Some(key)).await?),
            None => None,
        };
        let models = self.zeron.models_on(harness, device.as_deref()).await?;
        Ok(json!({
            "harness": harness,
            "models": models.iter().map(|m| json!({
                "id": m.id,
                "label": m.label,
                "description": m.description,
                "reasoningLevels": m.reasoning_levels,
            })).collect::<Vec<_>>()
        }))
    }

    async fn list_chats(&self, args: ListChatsArgs) -> anyhow::Result<Value> {
        let (mut chats, spaces, sessions) = tokio::try_join!(
            self.zeron.chats(),
            self.zeron.spaces(),
            self.zeron.sessions()
        )?;
        if let Some(project) = args.project.as_deref() {
            let (space, _) = self
                .zeron
                .resolve_target(Some(project), args.device.as_deref())
                .await?;
            let space = space.expect("project provided");
            chats.retain(|c| c.space_id.as_deref() == Some(space.id.as_str()));
        }
        if args.device.is_some() {
            let device = self.zeron.resolve_device_id(args.device.as_deref()).await?;
            chats.retain(|c| c.device_id == device);
        }
        if !args.include_archived {
            chats.retain(|c| !c.archived);
        }
        if let Some(parent) = args.parent.as_deref() {
            let parent = self.zeron.resolve_chat(parent).await?;
            chats.retain(|c| c.parent_chat_id.as_deref() == Some(parent.id.as_str()));
        }
        chats.sort_by(|a, b| {
            let a_at = a.last_message_at.unwrap_or(a.created_at);
            let b_at = b.last_message_at.unwrap_or(b.created_at);
            b_at.cmp(&a_at)
        });
        let total = chats.len();
        let limit = args.limit.unwrap_or(50).clamp(1, 500);
        Ok(json!({
            "total": total,
            "chats": chats.iter().take(limit)
                .map(|c| summarize_chat(c, &spaces, &sessions))
                .collect::<Vec<_>>()
        }))
    }

    async fn get_chat(&self, args: ChatArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        let (spaces, sessions) = tokio::try_join!(self.zeron.spaces(), self.zeron.sessions())?;
        let mut summary = summarize_chat(&chat, &spaces, &sessions);
        match self
            .zeron
            .window_of(&chat, TranscriptWindow::tail(1))
            .await
        {
            Ok(view) => {
                let rendered = render_entries(&view.entries, RenderOptions::default());
                summary["messageCount"] = json!(view.info.total);
                summary["pendingInput"] = if summary["statusStale"] == true {
                    Value::Null
                } else {
                    json!(view.info.pending_input)
                };
                summary["lastMessage"] = rendered.last().map(|m| json!(m)).unwrap_or(Value::Null);
            }
            Err(error) => summary["transcriptError"] = json!(format!("{error:#}")),
        }
        Ok(summary)
    }

    async fn create_chat(&self, mut args: CreateChatArgs, index: usize) -> anyhow::Result<Value> {
        let explicit_parent = args
            .parent
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        anyhow::ensure!(
            args.kind != Some(ChatKind::Chat) || explicit_parent.is_none(),
            "kind chat cannot have a parent"
        );
        let parent_chat_id = if args.kind == Some(ChatKind::Chat) {
            None
        } else {
            match explicit_parent {
                Some(key) => Some(self.zeron.resolve_chat(key).await?.id),
                None => self.zeron.origin().chat_id.clone(),
            }
            .filter(|parent| !cielon_proto::voice::is_orchestrator_chat(parent))
        };
        anyhow::ensure!(
            !matches!(args.kind, Some(ChatKind::Side | ChatKind::Subagent)) || parent_chat_id.is_some(),
            "kind {} requires a parent or origin chat",
            if args.kind == Some(ChatKind::Side) { "side" } else { "subagent" }
        );
        let kind = match (args.kind, parent_chat_id.is_some()) {
            (_, false) => ChatKind::Chat,
            (Some(ChatKind::Side), true) => ChatKind::Side,
            (_, true) => ChatKind::Subagent,
        };

        let mut ceiling = AccessMode::FullAccess;
        let mut sandbox_ceiling = SandboxLevel::DangerFullAccess;
        let mut own: Option<Chat> = None;
        let mut own_cwd: Option<String> = None;
        let mut parent_chat: Option<Chat> = None;
        let mut parent_cwd: Option<String> = None;
        let mut max_depth: u8 = 1;
        let mut local_device_cache: Option<String> = None;
        let mut cached_mission_board: Option<Option<cielon_proto::MissionBoard>> = None;
        // Resolve origin and parent chats upfront so Navigator `cwd`s are available
        // for `reuse_worktree_of` distinctness validation BEFORE configuring or creating a chat.
        let origin_chat = if let Some(origin_id) = self.zeron.origin().chat_id.as_deref()
            && !cielon_proto::voice::is_orchestrator_chat(origin_id)
        {
            let resolved = self.zeron.resolve_chat(origin_id).await?;
            own_cwd = resolved.cwd.clone();
            Some(resolved)
        } else {
            None
        };
        if let Some(parent_id) = parent_chat_id.as_deref() {
            let resolved = if origin_chat
                .as_ref()
                .is_some_and(|origin| origin.id == parent_id)
            {
                origin_chat.clone().unwrap()
            } else {
                self.zeron.resolve_chat(parent_id).await?
            };
            parent_cwd = resolved.cwd.clone();
            parent_chat = Some(resolved);
        }
        let reused_worktree = if let Some(reuse_id) = args.reuse_worktree_of.as_deref() {
            let board_id = parent_chat_id
                .as_deref()
                .or(self.zeron.origin().chat_id.as_deref())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "reuse_worktree_of requires a parent or origin Navigator chat with a Mission Board"
                    )
                })?;
            let board = self.fetch_mission_board(board_id).await?;
            let mut nav_cwds: Vec<&str> = Vec::new();
            if origin_chat.is_some() {
                nav_cwds.push(own_cwd.as_deref().unwrap_or(""));
            }
            if parent_chat.is_some() {
                nav_cwds.push(parent_cwd.as_deref().unwrap_or(""));
            }
            let resolved =
                navigator::resolve_reused_worktree(board.as_ref(), reuse_id, &nav_cwds)?;
            cached_mission_board = Some(board);
            Some(resolved)
        } else {
            None
        };
        let has_explicit_cwd = args
            .cwd
            .as_deref()
            .map(str::trim)
            .is_some_and(|c| !c.is_empty());
        let reusing_checkout = reused_worktree.is_some() || has_explicit_cwd;
        let explicit_harness = args
            .harness
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let explicit_model = args.model.is_some();
        let explicit_reasoning = args.reasoning.is_some();
        let mut navigator_crew: Option<(navigator::DispatchCrew, Option<HarnessId>)> = None;
        let mut pre_resolved_target: Option<(Option<Space>, String)> = None;
        let mut role_description_prefix: Option<(String, String)> = None;
        if let Some(origin) = origin_chat {
            if origin.is_navigator() {
                let mut implementer_harness = None;
                let lookup_task_id = args.task_id.as_deref().or(args.reuse_worktree_of.as_deref());
                if let Some(task_id) = lookup_task_id {
                    // Match the board used by bind_worker_to_mission before choosing any defaults.
                    let board_id = parent_chat_id.as_deref().unwrap_or(&origin.id);
                    let board = match cached_mission_board.take() {
                        Some(board) => board,
                        None => self.fetch_mission_board(board_id).await?,
                    };
                    if let Some(task) = board.as_ref().and_then(|b| b.task(task_id)) {
                        implementer_harness = task.harness;
                        if args.task_id.as_deref() == Some(task_id) {
                            if args
                                .role
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .is_none()
                            {
                                args.role = Some(task.effective_role_name().to_string());
                            }
                            let effective_role_read_only = args
                                .role
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(cielon_proto::MissionRole::parse_with_name)
                                .is_some_and(|(role, _)| role.is_read_only());
                            if args.isolation.is_none()
                                && task.isolation != cielon_proto::TaskIsolation::Auto
                                && !(task.isolation == cielon_proto::TaskIsolation::Worktree
                                    && (reusing_checkout || effective_role_read_only))
                                && !(task.isolation == cielon_proto::TaskIsolation::Cloud
                                    && args.cloud == Some(false))
                            {
                                args.isolation = Some(task.isolation);
                            }
                        }
                    }
                }
                let crew: navigator::DispatchCrew = serde_json::from_value(self.list_crew().await?)?;
                local_device_cache = self.zeron.local_device_id().await.ok();
                let has_explicit_device = args
                    .device
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                let has_project = args
                    .project
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty());
                if (has_project || has_explicit_device)
                    && !(args.isolation == Some(cielon_proto::TaskIsolation::Cloud)
                        && has_explicit_device)
                {
                    pre_resolved_target = Some(
                        self.zeron
                            .resolve_target(args.project.as_deref(), args.device.as_deref())
                            .await?,
                    );
                }
                let device_before_configure = args.device.clone();
                crew.configure_with_resolved_device(
                    &mut args,
                    implementer_harness,
                    local_device_cache.as_deref(),
                    pre_resolved_target.as_ref().map(|(_, dev)| dev.as_str()),
                )?;
                if args.device != device_before_configure {
                    pre_resolved_target = None;
                }
                max_depth = crew.max_depth.clamp(1, 3);
                let navigator_access = origin.config.as_ref()
                    .map(|config| config.access)
                    .unwrap_or(AccessMode::AutoAcceptEdits);
                let effective_role = args
                    .role
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(cielon_proto::MissionRole::parse_with_name)
                    .map(|(role, name)| name.unwrap_or_else(|| role.as_str().to_string()))
                    .unwrap_or_else(|| "implementer".to_string());
                ceiling = crew.worker_ceiling(&effective_role, navigator_access);
                sandbox_ceiling = if ceiling.is_full_access() {
                    SandboxLevel::DangerFullAccess
                } else {
                    SandboxLevel::WorkspaceWrite
                };
                navigator_crew = Some((crew, implementer_harness));
            } else {
                if let Some(config) = &origin.config {
                    ceiling = config.access;
                    sandbox_ceiling = config.sandbox;
                }
                if let Some(requested_role) = args
                    .role
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    && let Ok(raw_crew) = self.list_crew().await
                    && let Ok(crew) = serde_json::from_value::<navigator::DispatchCrew>(raw_crew)
                {
                    local_device_cache = self.zeron.local_device_id().await.ok();
                    let has_explicit_device = args
                        .device
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty());
                    let has_project = args
                        .project
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty());
                    if (has_project || has_explicit_device)
                        && !(args.isolation == Some(cielon_proto::TaskIsolation::Cloud)
                            && has_explicit_device)
                    {
                        pre_resolved_target = self
                            .zeron
                            .resolve_target(args.project.as_deref(), args.device.as_deref())
                            .await
                            .ok();
                    }
                    let device_before_configure = args.device.clone();
                    if crew
                        .configure_with_resolved_device(
                            &mut args,
                            None,
                            local_device_cache.as_deref(),
                            pre_resolved_target.as_ref().map(|(_, dev)| dev.as_str()),
                        )
                        .is_ok()
                    {
                        if args.device != device_before_configure {
                            pre_resolved_target = None;
                        }
                        if let Some(spec) = crew.preset.role_spec(&requested_role) {
                            let desc = spec.description.trim();
                            if !desc.is_empty() {
                                role_description_prefix =
                                    Some((spec.role.to_ascii_lowercase(), desc.to_owned()));
                            }
                        }
                    }
                }
            }
            if origin.parent_chat_id.is_some() {
                let chats = self.zeron.chats().await.unwrap_or_default();
                let mut depth = 0u8;
                let mut cur = origin.id.as_str();
                let mut seen = std::collections::HashSet::new();
                while seen.insert(cur.to_string()) {
                    if let Some(parent) = chats
                        .iter()
                        .find(|c| c.id == cur)
                        .and_then(|c| c.parent_chat_id.as_deref())
                    {
                        depth = depth.saturating_add(1);
                        cur = parent;
                    } else {
                        break;
                    }
                }
                anyhow::ensure!(
                    origin.is_navigator() && depth < max_depth,
                    "A delegated chat can't create chats of its own (max delegation depth is {max_depth}). Do the work in this chat, or ask the chat that started you."
                );
            }
            own = Some(origin);
        }
        if let Some(parent) = parent_chat.as_ref() {
            if parent.parent_chat_id.is_some() {
                anyhow::ensure!(
                    parent.is_navigator() && max_depth >= 2,
                    "{} is itself a delegated chat: increase max delegation depth in Navigator settings to nest further.",
                    parent.title.as_deref().unwrap_or(&parent.id)
                );
            }
        }
        if args.isolation == Some(cielon_proto::TaskIsolation::Cloud) {
            anyhow::ensure!(
                args.cloud != Some(false),
                "isolation 'cloud' cannot be used with cloud=false"
            );
            anyhow::ensure!(
                args.device
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none(),
                "isolation 'cloud' cannot be combined with an explicit device target"
            );
            args.cloud = Some(true);
        }
        let cloud = args.cloud.unwrap_or(false);
        let (space, device_id) = match pre_resolved_target {
            Some(resolved) => resolved,
            None => {
                self.zeron
                    .resolve_target(args.project.as_deref(), args.device.as_deref())
                    .await?
            }
        };
        let local_device = match local_device_cache {
            Some(id) => Some(id),
            None => self.zeron.local_device_id().await.ok(),
        };
        if args.isolation == Some(cielon_proto::TaskIsolation::Remote) {
            anyhow::ensure!(
                !cloud,
                "isolation 'remote' cannot be combined with cloud=true"
            );
            let local_device = match local_device.as_deref() {
                Some(id) => id.to_owned(),
                None => self.zeron.local_device_id().await?,
            };
            anyhow::ensure!(
                device_id != local_device,
                "isolation 'remote' requires a remote target device (resolved to local device {local_device})"
            );
        }
        let is_navigator_origin = own.as_ref().is_some_and(Chat::is_navigator);
        let is_remote_target = local_device
            .as_deref()
            .is_some_and(|local| device_id != local);
        let own_model = own
            .as_ref()
            .and_then(|own| own.config.as_ref())
            .map(|c| (c.harness, c.model.clone()));
        let inherited = own
            .filter(|_| kind == ChatKind::Subagent && self.delegation() == Delegation::Parent)
            .filter(|own| {
                args.project.is_none() && !cloud && own.device_id == device_id && parent_chat_id.as_deref() == Some(own.id.as_str())
            });
        let space = match inherited.as_ref().and_then(|own| own.space_id.as_deref()) {
            Some(id) if space.is_none() => self.zeron.spaces().await?.into_iter().find(|s| s.id == id),
            _ => space,
        };
        let find_cloud_host = |devices: &[cielon_proto::Device]| -> Option<String> {
            devices
                .iter()
                .find(|d| {
                    d.capabilities
                        .iter()
                        .any(|c| c == cielon_proto::CLOUD_ACCOUNT_CAPABILITY)
                })
                .or_else(|| {
                    devices
                        .iter()
                        .find(|d| cielon_proto::is_cloud_device(&d.id, &d.platform))
                })
                .map(|d| d.id.clone())
        };
        let cloud_host: Option<String> = if cloud {
            if cielon_proto::is_cloud_device(&device_id, "")
                || device_id == cielon_proto::CLOUD_ACCOUNTS_DEVICE
                || device_id == "org-cloud"
            {
                Some(device_id.clone())
            } else if is_navigator_origin {
                let devices = self
                    .zeron
                    .devices()
                    .await
                    .context("Failed to discover Cloud host via list_devices")?;
                let host = find_cloud_host(&devices).ok_or_else(|| {
                    anyhow::anyhow!(
                        "No Cloud host device found (see list_devices). Connect a Cloud host before dispatching a Navigator Cloud chat."
                    )
                })?;
                Some(host)
            } else {
                self.zeron
                    .devices()
                    .await
                    .ok()
                    .and_then(|devices| find_cloud_host(&devices))
            }
        } else {
            None
        };
        let harnesses = if cloud {
            if let Some(cloud_device) = cloud_host.as_deref() {
                self.zeron.harnesses_on(Some(cloud_device)).await?
            } else {
                anyhow::ensure!(
                    !is_navigator_origin,
                    "No Cloud host device found (see list_devices). Connect a Cloud host before dispatching a Navigator Cloud chat."
                );
                Vec::new()
            }
        } else {
            self.zeron.harnesses_on(Some(&device_id)).await?
        };
        if !explicit_harness
            && (is_remote_target || cloud)
            && let Some((ref crew, implementer_harness)) = navigator_crew
        {
            let current_connected = args
                .harness
                .as_deref()
                .and_then(|raw| parse_enum::<HarnessId>("harness", raw).ok())
                .filter(|id| !cloud || CLOUD_HARNESSES.contains(id))
                .and_then(|id| harnesses.iter().find(|h| h.id == id))
                .is_some_and(|info| {
                    let remote_unverified_account = is_remote_target
                        && !cloud
                        && info.id.uses_agent_accounts()
                        && info.signed_in != Some(true);
                    info.connected() && !remote_unverified_account
                });
            if !current_connected {
                if !explicit_model {
                    args.model = None;
                }
                if !explicit_reasoning {
                    args.reasoning = None;
                }
                let target_label = if let Some(cloud_device) = cloud_host.as_deref() {
                    format!("Cloud device {cloud_device}")
                } else {
                    format!("device {device_id}")
                };
                crew.select_destination_harness(
                    &mut args,
                    implementer_harness,
                    &harnesses,
                    is_remote_target && !cloud,
                    cloud,
                    &target_label,
                )?;
            }
        }
        let harness = match args.harness.as_deref() {
            Some(raw) if cloud => {
                let id: HarnessId = parse_enum("harness", raw).map_err(anyhow::Error::msg)?;
                anyhow::ensure!(
                    CLOUD_HARNESSES.contains(&id),
                    "Cloud doesn't run {raw}: it runs the built-in agents only"
                );
                if let Some(cloud_device) = cloud_host.as_deref() {
                    let info = harnesses.iter().find(|h| h.id == id).ok_or_else(|| {
                        anyhow::anyhow!(
                            "harness {raw} is not available on Cloud device {cloud_device} (see list_harnesses with device)"
                        )
                    })?;
                    anyhow::ensure!(
                        info.connected(),
                        "harness {raw} is not connected (signed out) on Cloud device {cloud_device}. Connect a Cloud account or choose a connected harness (see list_harnesses with device)."
                    );
                } else if is_navigator_origin {
                    anyhow::bail!(
                        "No Cloud host device found (see list_devices). Cannot verify connectivity for Cloud harness {raw}."
                    );
                }
                id
            }
            None if cloud => {
                if let Some(cloud_device) = cloud_host.as_deref() {
                    let cloud_connected: Vec<HarnessInfo> = harnesses
                        .iter()
                        .filter(|h| CLOUD_HARNESSES.contains(&h.id) && h.connected())
                        .cloned()
                        .collect();
                    default_harness(&cloud_connected).with_context(|| {
                        format!(
                            "Cloud device {cloud_device} (no connected Cloud harness; connect a Cloud account or check list_harnesses with device)"
                        )
                    })?
                } else if is_navigator_origin {
                    anyhow::bail!(
                        "No Cloud host device found (see list_devices). Cannot select a connected Cloud harness."
                    );
                } else {
                    CLOUD_HARNESSES[0]
                }
            }
            Some(raw) => {
                let id: HarnessId = parse_enum("harness", raw).map_err(anyhow::Error::msg)?;
                let info = harnesses
                    .iter()
                    .find(|h| h.id == id && h.available())
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "harness {raw} is not available on device {device_id} (see list_harnesses with device)"
                        )
                    })?;
                if is_navigator_origin {
                    let remote_unverified_account = is_remote_target
                        && id.uses_agent_accounts()
                        && info.signed_in != Some(true);
                    anyhow::ensure!(
                        info.connected() && !remote_unverified_account,
                        "harness {raw} is not connected (signed out) on device {device_id}. Sign in on device {device_id} or choose a connected harness (see list_harnesses with device)."
                    );
                }
                id
            }
            None => default_harness(&harnesses).with_context(|| format!("device {device_id}"))?,
        };
        if let Some(model) = args.model.as_deref().filter(|_| !cloud) {
            let models = self.zeron.models_on(harness, Some(&device_id)).await?;
            anyhow::ensure!(
                models.iter().any(|m| m.id == model),
                "model {model:?} is not offered by {harness:?} on device {device_id}; available: {}",
                models
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let model = match args.model.clone() {
            Some(model) => Some(model),
            None if cloud => None,
            None => match own_model
                .filter(|(own_harness, _)| *own_harness == harness)
                .and_then(|(_, model)| model)
            {
                Some(inherited) => self
                    .zeron
                    .models_on(harness, Some(&device_id))
                    .await
                    .ok()
                    .filter(|models| models.iter().any(|m| m.id == inherited))
                    .map(|_| inherited),
                None => None,
            },
        };
        let reasoning: Option<ReasoningLevel> = match args.reasoning.as_deref() {
            Some(raw) => Some(parse_enum("reasoning level", raw).map_err(anyhow::Error::msg)?),
            None => None,
        };
        let parsed_role = args
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(cielon_proto::MissionRole::parse_with_name);
        let role_is_read_only = parsed_role
            .as_ref()
            .is_some_and(|(role, _)| role.is_read_only());
        // An explicit sandbox request must still respect read-only roles.
        if args.sub_navigator || role_is_read_only {
            sandbox_ceiling = SandboxLevel::ReadOnly;
        }
        let asked_sandbox: SandboxLevel = match args.sandbox.as_deref() {
            Some(raw) => parse_enum("sandbox", raw).map_err(anyhow::Error::msg)?,
            None if sandbox_ceiling == SandboxLevel::ReadOnly => SandboxLevel::ReadOnly,
            None => SandboxLevel::WorkspaceWrite,
        };
        let modes = harnesses
            .iter()
            .find(|h| h.id == harness)
            .filter(|_| !cloud)
            .map(|info| info.access_modes.as_slice())
            .unwrap_or_default();
        let asked_access: AccessMode = match args.access.as_deref() {
            Some(raw) => parse_enum("access", raw).map_err(anyhow::Error::msg)?,
            None => delegation::inherited_access(ceiling, modes),
        };
        let (sandbox, access, capped) =
            cielon_proto::cap_access((asked_sandbox, asked_access), (sandbox_ceiling, ceiling));
        let capped = capped.then(|| {
            format!(
                "This chat runs {} in a {} sandbox, so the new chat runs with no more: {}, {} sandbox (asked {}, {}).",
                ceiling.label(),
                sandbox_ceiling.label(),
                access.label(),
                sandbox.label(),
                asked_access.label(),
                asked_sandbox.label(),
            )
        });
        if let Some(info) = harnesses.iter().find(|h| h.id == harness).filter(|_| !cloud) {
            let modes = &info.access_modes;
            anyhow::ensure!(
                access.is_full_access() || modes.contains(&access),
                "{harness:?} on device {device_id} cannot run {} (accessModes: {})",
                access.label(),
                modes.iter().map(|m| m.label()).collect::<Vec<_>>().join(", ")
            );
            anyhow::ensure!(
                !args.plan || info.supports_plan,
                "{harness:?} on device {device_id} has no plan mode"
            );
        }
        let config = ChatConfig {
            harness,
            model: model.clone(),
            reasoning,
            unrecognized_reasoning: None,
            unrecognized_sandbox: None,
            model_options: Default::default(),
            sandbox,
            access,
            plan: args.plan,
        };

        let chat_id = uuid::Uuid::new_v4().to_string();
        let mut mutate = json!({
            "op": "createChat",
            "chatId": chat_id,
            "deviceId": device_id,
            "config": config,
        });
        if let Some(space) = &space {
            mutate["spaceId"] = json!(space.id);
        }
        if let Some(parent) = &parent_chat_id {
            mutate["parentChatId"] = json!(parent);
            mutate["childKind"] = json!(match kind {
                ChatKind::Side => cielon_proto::ChildKind::Side,
                _ => cielon_proto::ChildKind::Subagent,
            });
        }
        let mut effective_branch = args
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .map(str::to_owned);
        let mut effective_cwd_override = args
            .cwd
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        // Reuse another task's validated worktree/branch when requested (for Reviewer, Integrator, or failover).
        let mut reused_worktree_path: Option<String> = None;
        let mut reused_worktree_id: Option<String> = None;
        if let Some(reused) = &reused_worktree {
            if effective_cwd_override.is_none() {
                effective_cwd_override = Some(reused.path.clone());
                reused_worktree_path = Some(reused.path.clone());
                reused_worktree_id = reused.worktree_id.clone();
            }
            if effective_branch.is_none() {
                effective_branch = reused.branch.clone();
            }
        }
        if let Some(branch) = &effective_branch {
            mutate["branch"] = json!(branch);
        }
        let requested_isolation = args.isolation.or_else(|| {
            if cloud {
                Some(cielon_proto::TaskIsolation::Cloud)
            } else if reusing_checkout || role_is_read_only {
                Some(cielon_proto::TaskIsolation::Shared)
            } else if inherited.as_ref().is_some_and(Chat::is_navigator) {
                Some(cielon_proto::TaskIsolation::Auto)
            } else {
                None
            }
        });
        if let Some(iso) = requested_isolation {
            mutate["isolation"] = json!(iso);
        }
        if args.sub_navigator {
            mutate["kind"] = json!(cielon_proto::ChatKind::Navigator);
        }
        let mut cwd = effective_cwd_override
            .or_else(|| inherited.as_ref().and_then(|own| own.cwd.clone()));
        if space.is_none()
            && cwd.is_none()
            && !cloud
            && self.zeron.devices().await?.iter().any(|d| {
                d.id == device_id
                    && d.capabilities
                        .iter()
                        .any(|c| c == cielon_proto::capabilities::PROJECTLESS_SCRATCH_V1)
            })
        {
            cwd = Some(cielon_proto::projectless::scratch_cwd(
                &chat_id,
                chrono::Utc::now(),
            ));
        }
        if let Some(cwd) = &cwd {
            mutate["cwd"] = json!(cwd);
        }
        if cloud {
            mutate["cloud"] = json!(true);
        }
        let created = self.zeron.mutate(mutate).await?;
        let (device_id, cwd) = if cloud {
            (
                created["deviceId"]
                    .as_str()
                    .map(str::to_owned)
                    .context("the engine didn't name the Cloud machine")?,
                created["cwd"].as_str().map(str::to_owned).or(cwd),
            )
        } else {
            (
                device_id,
                created["cwd"].as_str().map(str::to_owned).or(cwd),
            )
        };
        let created_branch = created["branch"]
            .as_str()
            .map(str::to_owned)
            .or(effective_branch);
        let created_worktree_id = created["worktreeId"].as_str().map(str::to_owned);
        let newly_provisioned_worktree_id = (created["newlyProvisionedWorktree"] == true)
            .then(|| created_worktree_id.clone())
            .flatten();
        let created_base_commit = created["baseCommit"].as_str().map(str::to_owned);
        let mut prior_mission_task: Option<(String, navigator::BoundWorkerRollback)> = None;
        if let (Some(parent_id), Some(task_id)) =
            (parent_chat_id.as_deref(), args.task_id.as_deref())
        {
            let mut nav_cwds: Vec<&str> = Vec::new();
            if let Some(c) = own_cwd.as_deref() {
                nav_cwds.push(c);
            }
            if let Some(c) = parent_cwd.as_deref() {
                nav_cwds.push(c);
            }
            let (bound_worktree_id, bound_worktree_path) = if created_worktree_id.is_some() {
                let distinct_path = cwd
                    .as_deref()
                    .filter(|p| is_distinct_worktree_path(p, &nav_cwds))
                    .map(str::to_owned);
                (
                    distinct_path.as_ref().and(created_worktree_id.clone()),
                    distinct_path,
                )
            } else if let Some(reused_path) = reused_worktree_path
                .as_deref()
                .filter(|p| cwd.as_deref() == Some(*p) && is_distinct_worktree_path(p, &nav_cwds))
            {
                (reused_worktree_id.clone(), Some(reused_path.to_owned()))
            } else {
                // Never record Navigator's own shared checkout (or non-worktree cwd) as `worktree_path`.
                (None, None)
            };
            let resolved_iso = if bound_worktree_path.is_some() {
                cielon_proto::TaskIsolation::Worktree
            } else if cloud {
                cielon_proto::TaskIsolation::Cloud
            } else {
                requested_isolation.unwrap_or(cielon_proto::TaskIsolation::Shared)
            };
            match self
                .bind_worker_to_mission(
                    parent_id,
                    task_id,
                    parsed_role.clone(),
                    &chat_id,
                    &device_id,
                    harness,
                    model.clone(),
                    resolved_iso,
                    bound_worktree_id,
                    bound_worktree_path,
                    created_branch.clone(),
                    created_base_commit.clone(),
                )
                .await
            {
                Ok(Some(rollback)) => {
                    prior_mission_task = Some((parent_id.to_string(), rollback));
                }
                Ok(None) => {}
                Err(err) => {
                    self.archive_rejected_chat(&chat_id, newly_provisioned_worktree_id.as_deref())
                        .await;
                    return Err(err.context("failed to persist Mission Board worker binding"));
                }
            }
        }
        if let Some(title) = args
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            self.zeron
                .mutate(json!({ "op": "renameChat", "chatId": chat_id, "title": title }))
                .await?;
        }

        Box::pin(self.note_handed(index, &chat_id, args.title.as_deref(), false)).await;

        let signed_out = harnesses
            .iter()
            .find(|h| h.id == harness)
            .is_some_and(|h| h.signed_in == Some(false));
        let mut result = json!({
            "chatId": chat_id,
            "kind": kind,
            "deviceId": device_id,
            "project": space.as_ref().map(|s| json!({ "id": s.id, "name": s.display_name(), "path": s.path })),
            "harness": harness,
            "model": model,
            "reasoning": reasoning,
            "title": args.title,
            "parentChatId": parent_chat_id,
            "cwd": cwd,
            "branch": created_branch,
            "worktreeId": created_worktree_id,
        });
        if let Some(capped) = &capped {
            result["accessCapped"] = json!(capped);
        }
        if signed_out {
            result["warning"] = json!(format!(
                "{harness:?} does not look signed in on this device, so its first turn may fail. Pick a connected harness (list_harnesses) if it does."
            ));
        }
        if let Some(prompt) = args.prompt.filter(|p| !p.trim().is_empty()) {
            let prompt = match &role_description_prefix {
                Some((role_slug, desc)) if !prompt.trim_start().starts_with("[Fleet role:") => {
                    format!("[Fleet role: {role_slug} — {desc}]\n\n{prompt}")
                }
                _ => prompt,
            };
            let chat = Chat {
                id: chat_id.clone(),
                device_id: device_id.clone(),
                title: args.title.clone(),
                archived: false,
                cwd: cwd.clone(),
                branch: created_branch.clone(),
                checkout_id: None,
                source_context: None,
                config: Some(config),
                last_message_preview: None,
                last_message_at: None,
                created_at: chrono::Utc::now(),
                harness_session_id: None,
                harness_session_cwd: None,
                harness_session_harness: None,
                parent_chat_id: parent_chat_id.clone(),
                child_kind: match kind {
                    ChatKind::Side => Some(cielon_proto::ChildKind::Side),
                    ChatKind::Subagent => Some(cielon_proto::ChildKind::Subagent),
                    ChatKind::Chat => None,
                },
                space_id: space.as_ref().map(|s| s.id.clone()),
                last_seen_at: None,
                room_gen: None,
                api_usage: None,
                kind: cielon_proto::ChatKind::Standard,
                navigator: None,
                sleep: None,
            };
            let wait = args.wait || args.mode == Some(delegation::Mode::Wait);
            let message_id = uuid::Uuid::new_v4().to_string();
            let task = match Box::pin(self.delegate(
                &chat,
                &message_id,
                wait,
                args.wake,
                args.title.as_deref(),
                false,
            ))
            .await
            {
                Ok(task) => task,
                Err(err) => {
                    let mut final_err = err;
                    if let Some((parent_id, rollback)) = prior_mission_task.take()
                        && let Err(rb_err) = self.rollback_worker_binding(&parent_id, &rollback).await
                    {
                        tracing::warn!(error = %rb_err, "failed to roll back Mission Board worker binding");
                        final_err = final_err.context(format!(
                            "delegation rejected and Mission Board rollback failed: {rb_err:#}"
                        ));
                    }
                    self.archive_rejected_chat(&chat_id, newly_provisioned_worktree_id.as_deref())
                        .await;
                    return Err(final_err);
                }
            };
            let queued_for_slot = task.as_ref().is_some_and(|t| t.queued_for_slot);
            let is_reviewer = parsed_role
                .as_ref()
                .is_some_and(|(r, _)| *r == cielon_proto::MissionRole::Reviewer);
            let delivered = if queued_for_slot {
                let started = task.as_ref().unwrap();
                Box::pin(self.enqueue_slot_delivery(
                    &chat,
                    space.as_ref(),
                    &harnesses,
                    None,
                    prompt,
                    message_id,
                    started,
                    args.task_id.as_deref(),
                    Some(is_reviewer),
                ))
                .await
            } else {
                Box::pin(self.deliver(&chat, space.as_ref(), &harnesses, None, prompt, "run", message_id)).await
            };
            let delivered = match self.sent_or_discard(task.as_ref(), delivered).await {
                Ok(delivered) => delivered,
                Err(err) => {
                    let mut final_err = err;
                    if let Some((parent_id, rollback)) = prior_mission_task.take()
                        && let Err(rb_err) = self.rollback_worker_binding(&parent_id, &rollback).await
                    {
                        tracing::warn!(error = %rb_err, "failed to roll back Mission Board worker binding");
                        final_err = final_err.context(format!(
                            "delivery failed and Mission Board rollback failed: {rb_err:#}"
                        ));
                    }
                    self.archive_rejected_chat(&chat_id, newly_provisioned_worktree_id.as_deref())
                        .await;
                    return Err(final_err);
                }
            };
            if !queued_for_slot
                && let (Some(parent_id), Some(task_id)) =
                    (parent_chat_id.as_deref(), args.task_id.as_deref())
            {
                self.commit_worker_dispatch(parent_id, task_id, &chat_id, is_reviewer)
                    .await
                    .context("worker started, but failed to persist Mission Board dispatch state")?;
            }
            result["sent"] = delivered.receipt;
            if let Some(task) = &task {
                task.describe(&mut result, wait);
            }
            let pending = Arc::new(PendingTurn {
                baseline: None,
                start: TurnStart {
                    after_message: Some(delivered.message_id),
                },
            });
            self.pending_turns
                .lock()
                .await
                .insert(chat.id.clone(), pending.clone());
            if wait {
                let turn = self
                    .await_pending_turn(&chat, pending, wait_duration(args.timeout_secs))
                    .await;
                if let Some(task) = &task {
                    self.after_wait(task, turn.as_ref().ok(), &mut result).await;
                }
                result["turn"] = turn?;
            }
        }
        Ok(result)
    }

    async fn read_chat(&self, args: ReadChatArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        let limit = args.limit.unwrap_or(40).clamp(1, 500);
        let view = self
            .zeron
            .window_of(
                &chat,
                TranscriptWindow {
                    limit,
                    offset: args.offset,
                    after: None,
                },
            )
            .await?;
        let rendered = render_entries(
            &view.entries,
            RenderOptions {
                include_reasoning: args.include_reasoning,
                include_tools: args.include_tools.unwrap_or(true),
            },
        );
        let total = view.info.total;
        let start = view.info.start;
        Ok(json!({
            "chatId": chat.id,
            "title": chat.title,
            "total": total,
            "returned": rendered.len(),
            "olderRemaining": start,
            "newerSkipped": total - start - view.entries.len(),
            "pendingInput": view.info.pending_input,
            "messages": rendered,
        }))
    }

    async fn send_message(&self, args: SendArgs, index: usize) -> anyhow::Result<Value> {
        let text = args.text.trim();
        if text.is_empty() {
            anyhow::bail!("text is empty");
        }
        let is_navigator_alias = self.delegation() == Delegation::Child
            && matches!(
                args.chat.trim().to_ascii_lowercase().as_str(),
                "@navigator" | "navigator"
            );
        let chat = if is_navigator_alias {
            self.resolve_parent_navigator().await?.1
        } else {
            self.zeron.resolve_chat(&args.chat).await?
        };
        if self.zeron.origin().chat_id.as_deref() == Some(chat.id.as_str()) {
            anyhow::bail!(
                "refusing to send a message to your own chat ({})",
                short(&chat.id)
            );
        }
        let (spaces, sessions) = tokio::try_join!(self.zeron.spaces(), self.zeron.sessions())?;
        let harnesses = if chat.config.is_some() {
            Vec::new()
        } else {
            self.zeron.harnesses_on(Some(&chat.device_id)).await?
        };
        let space = chat
            .space_id
            .as_deref()
            .and_then(|id| spaces.iter().find(|s| s.id == id));
        let baseline = session_for(&sessions, &chat);
        if !is_navigator_alias {
            self.ensure_within_reach(&chat, args.peer).await?;
        }
        let (mode, wait) = match args.mode.as_deref().unwrap_or("auto") {
            "async" => ("auto", false),
            "wait" => ("auto", true),
            mode => (mode, args.wait),
        };
        let chosen = resolve_delivery_mode(mode, baseline.as_ref(), &chat.id)?;
        let body = self.attribute(&chat, text).await;
        let mut result = json!({
            "chatId": chat.id,
            "title": chat.title,
        });
        let message_id = uuid::Uuid::new_v4().to_string();
        let child = self.is_delegate(&chat);
        // Run guardrail registration checks BEFORE delivering or queueing executable work so
        // rejected queued turns never leave work queued; pass `steer = true` only when the
        // session appears active, and respect the engine's authoritative `steeredActiveTurn`.
        let task = if child {
            self.delegate(
                &chat,
                &message_id,
                wait,
                args.wake,
                chat.title.as_deref(),
                chosen == "steer",
            )
            .await?
        } else {
            None
        };
        let effective_mode = if chosen == "steer"
            && task.as_ref().is_some_and(|t| !t.steered_active_turn)
        {
            if baseline
                .as_ref()
                .is_some_and(|s| s.status == SessionStatus::Working)
            {
                "queue"
            } else {
                "run"
            }
        } else {
            chosen
        };
        let queued_for_slot = task.as_ref().is_some_and(|t| t.queued_for_slot);
        let delivered = if queued_for_slot {
            let started = task.as_ref().unwrap();
            self.enqueue_slot_delivery(
                &chat,
                space,
                &harnesses,
                baseline.as_ref(),
                body,
                message_id,
                started,
                None,
                None,
            )
            .await
        } else {
            self.deliver(
                &chat,
                space,
                &harnesses,
                baseline.as_ref(),
                body,
                effective_mode,
                message_id,
            )
            .await
        };
        let delivered = self.sent_or_discard(task.as_ref(), delivered).await?;
        // Count every new turn or queued attempt (run/queue), but NOT genuine mid-turn steering
        // or slot-queued tasks (whose board state commits when Supervisor promotes them).
        if child
            && !queued_for_slot
            && effective_mode != "steer"
            && let Some(origin) = self.zeron.origin().chat_id.as_deref()
        {
            self.note_worker_message_dispatched(origin, &chat.id)
                .await
                .context("message delivered, but failed to update Mission Board attempt state")?;
        }
        Box::pin(self.note_handed(index, &chat.id, None, true)).await;
        result["sent"] = delivered.receipt;
        if let Some(task) = &task {
            task.describe(&mut result, wait);
        }
        let pending = Arc::new(PendingTurn {
            baseline,
            start: TurnStart {
                after_message: Some(delivered.message_id),
            },
        });
        self.pending_turns
            .lock()
            .await
            .insert(chat.id.clone(), pending.clone());
        if wait {
            let turn = self
                .await_pending_turn(&chat, pending, wait_duration(args.timeout_secs))
                .await;
            if let Some(task) = &task {
                self.after_wait(task, turn.as_ref().ok(), &mut result).await;
            }
            result["turn"] = turn.unwrap_or_else(|error| {
                json!({
                    "outcome": "unknown",
                    "followError": format!("{error:#}"),
                    "replies": [],
                })
            });
        }
        Ok(result)
    }

    async fn wait_for_turn(&self, args: WaitArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        let pending = self.pending_turns.lock().await.get(&chat.id).cloned();
        let turn = match pending {
            Some(pending) => {
                self.await_pending_turn(&chat, pending, wait_duration(args.timeout_secs))
                    .await?
            }
            None => {
                self.await_turn(
                    &chat,
                    None,
                    false,
                    wait_duration(args.timeout_secs),
                    TurnStart::default(),
                )
                .await?
            }
        };
        self.acknowledge_turn(&chat, &turn).await;
        Ok(json!({ "chatId": chat.id, "title": chat.title, "turn": turn }))
    }

    async fn archive_chat(&self, args: ArchiveArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        self.ensure_within_reach(&chat, args.peer).await?;
        let archived = args.archived.unwrap_or(true);
        if archived {
            self.acknowledge_turn(&chat, &json!({ "outcome": "interrupted" })).await;
        }
        self.zeron
            .mutate(json!({ "op": "setChatArchived", "chatId": chat.id, "archived": archived }))
            .await?;
        Ok(json!({ "chatId": chat.id, "title": chat.title, "archived": archived }))
    }

    async fn show_visual(&self, args: ShowVisualArgs) -> anyhow::Result<Value> {
        let chat_id = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .context("show_visual only works from an agent Cielon launched in a chat")?;
        if args.guide {
            return Ok(json!({ "guide": SHOW_VISUAL_GUIDE }));
        }
        if args.script.trim().is_empty() {
            anyhow::bail!("show_visual requires `script` (or pass `guide: true` to read the API reference)");
        }
        if args.title.trim().is_empty() {
            anyhow::bail!("show_visual requires `title`");
        }
        let cwd = self.zeron.origin().cwd.as_deref();
        let assets = read_visual_assets(&args.assets, cwd).await?;
        let shown = self
            .zeron
            .call(
                cielon_rpc::methods::PUBLISH_VISUAL,
                json!({
                    "chatId": chat_id,
                    "title": args.title,
                    "script": args.script,
                    "assets": assets,
                }),
            )
            .await?;
        Ok(json!({
            "visual": shown,
            "message": "Shown to the reader above your reply. Don't mention or describe the visual; reply with only what it doesn't already say.",
        }))
    }

    async fn show_image(&self, args: ShowImageArgs) -> anyhow::Result<Value> {
        use base64::Engine as _;
        let chat_id = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .context("show_image only works from an agent Cielon launched in a chat")?;
        let cwd = self.zeron.origin().cwd.as_deref();
        let bytes = read_image(&args.path, cwd).await?;
        let name = std::path::Path::new(&args.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        let shown = self
            .zeron
            .call(
                cielon_rpc::methods::PUBLISH_IMAGE,
                json!({
                    "chatId": chat_id,
                    "name": name,
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                }),
            )
            .await?;
        Ok(json!({
            "image": shown,
            "message": "Shown to the reader above your reply. Don't mention or describe the image; reply with only what it doesn't already show.",
        }))
    }

    async fn wait_on_background(&self, args: WaitOnBackgroundArgs) -> anyhow::Result<Value> {
        let chat_id = self
            .zeron
            .origin()
            .chat_id
            .clone()
            .context("wait_on_background only works from an agent Cielon launched in a chat")?;
        let waiting = args.waiting.unwrap_or(true);
        let marked = self
            .zeron
            .call(
                cielon_rpc::methods::AWAIT_BACKGROUND,
                json!({ "chatId": chat_id, "taskIds": args.task_ids, "waiting": waiting }),
            )
            .await?;
        let none_matched = marked["matched"].as_array().is_none_or(Vec::is_empty);
        let message = if none_matched {
            "None of those are running background tasks of yours now (they may have ended): nothing is waited on."
        } else if waiting {
            "This chat reads as waiting on that work after your turn, until it ends and you're woken."
        } else {
            "No longer waited on."
        };
        Ok(json!({
            "matched": marked["matched"],
            "unmatched": marked["unmatched"],
            "message": message,
        }))
    }

    async fn interrupt_chat(&self, args: ActArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        self.ensure_within_reach(&chat, args.peer).await?;
        let command_id = self
            .zeron
            .queue_command(&chat.id, &SessionCommandPayload::Interrupt {})
            .await?;
        self.acknowledge_turn(&chat, &json!({ "outcome": "interrupted" })).await;
        Ok(json!({ "chatId": chat.id, "commandId": command_id }))
    }

    async fn respond_to_input(&self, args: RespondArgs) -> anyhow::Result<Value> {
        let chat = self.zeron.resolve_chat(&args.chat).await?;
        self.ensure_within_reach(&chat, args.peer).await?;
        let request_id = match args.request_id {
            Some(id) => id,
            None => self
                .zeron
                .window_of(&chat, TranscriptWindow::tail(1))
                .await?
                .info
                .pending_input
                .map(|p| p.request_id)
                .ok_or_else(|| {
                    anyhow::anyhow!("chat {} has no pending question", short(&chat.id))
                })?,
        };
        if args.answers.is_empty() {
            anyhow::bail!("answers is empty");
        }
        let answers = args
            .answers
            .into_iter()
            .map(|a| UserInputAnswer {
                question_id: a.question_id,
                labels: a.labels,
            })
            .collect();
        let command_id = self
            .zeron
            .queue_command(
                &chat.id,
                &SessionCommandPayload::RespondInput {
                    request_id: request_id.clone(),
                    answers,
                },
            )
            .await?;
        Ok(json!({ "chatId": chat.id, "requestId": request_id, "commandId": command_id }))
    }

    async fn attribute(&self, target: &Chat, text: &str) -> String {
        let Some(origin_id) = self.zeron.origin().chat_id.as_deref() else {
            return text.to_owned();
        };
        if origin_id == target.id {
            return text.to_owned();
        }
        let title = match self.zeron.resolve_chat(origin_id).await {
            Ok(chat) => chat.title,
            Err(_) => None,
        };
        let label = match title {
            Some(title) if !title.trim().is_empty() => {
                format!("{} ({})", title.trim(), short(origin_id))
            }
            _ => short(origin_id).to_owned(),
        };
        cielon_proto::agent_messages::agent_message(&label, origin_id, text)
    }

    #[allow(clippy::too_many_arguments)]
    async fn enqueue_slot_delivery(
        &self,
        chat: &Chat,
        space: Option<&Space>,
        harnesses: &[HarnessInfo],
        session: Option<&Session>,
        text: String,
        new_message_id: String,
        started: &delegation::Started,
        mission_task_id: Option<&str>,
        is_reviewer: Option<bool>,
    ) -> anyhow::Result<Delivered> {
        let harness = chat
            .config
            .as_ref()
            .map(|c| c.harness)
            .map_or_else(|| default_harness(harnesses), Ok)?;
        let (status, _) = status_of(session);
        let config = chat.config.clone();
        let cwd = chat
            .cwd
            .clone()
            .or_else(|| space.map(|s| s.path.clone()))
            .unwrap_or_else(|| "~".into());
        let request = RunRequest {
            mcp: None,
            prompt: text,
            harness: Some(harness),
            model: config.as_ref().and_then(|c| c.model.clone()),
            reasoning: config.as_ref().and_then(|c| c.reasoning),
            model_options: config
                .as_ref()
                .map(|c| c.model_options.clone())
                .unwrap_or_default(),
            cwd,
            sandbox: config
                .as_ref()
                .map(|c| c.sandbox)
                .unwrap_or(SandboxLevel::WorkspaceWrite),
            auto_approve: false,
            access: config.as_ref().map(|c| c.access).unwrap_or_default(),
            plan: config.as_ref().is_some_and(|c| c.plan),
            code_mode: false,
            zeron_mcp_only: false,
            resume: None,
            attachments: Vec::new(),
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            system_instructions: None,
            disable_native_subagents: false,
        };
        let payload = SessionCommandPayload::Run {
            request,
            message_id: new_message_id.clone(),
        };
        let ok = self
            .enqueue_slot_command(&started.task_id, &payload, mission_task_id, is_reviewer)
            .await?;
        anyhow::ensure!(
            ok,
            "failed to attach queued slot command to delegated task {}",
            started.task_id
        );
        Ok(Delivered {
            receipt: json!({
                "delivery": "queuedForSlot",
                "id": started.task_id,
                "chatStatusAtSend": status,
            }),
            message_id: new_message_id,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver(
        &self,
        chat: &Chat,
        space: Option<&Space>,
        harnesses: &[HarnessInfo],
        session: Option<&Session>,
        text: String,
        mode: &str,
        new_message_id: String,
    ) -> anyhow::Result<Delivered> {
        let harness = chat
            .config
            .as_ref()
            .map(|c| c.harness)
            .map_or_else(|| default_harness(harnesses), Ok)?;
        let (status, _) = status_of(session);
        let chosen = resolve_delivery_mode(mode, session, &chat.id)?;
        let (id, message_id) = match chosen {
            "run" => {
                let config = chat.config.clone();
                let cwd = chat
                    .cwd
                    .clone()
                    .or_else(|| space.map(|s| s.path.clone()))
                    .unwrap_or_else(|| "~".into());
                let request = RunRequest {
                    mcp: None,
                    prompt: text,
                    harness: Some(harness),
                    model: config.as_ref().and_then(|c| c.model.clone()),
                    reasoning: config.as_ref().and_then(|c| c.reasoning),
                    model_options: config
                        .as_ref()
                        .map(|c| c.model_options.clone())
                        .unwrap_or_default(),
                    cwd,
                    sandbox: config
                        .as_ref()
                        .map(|c| c.sandbox)
                        .unwrap_or(SandboxLevel::WorkspaceWrite),
                    auto_approve: false,
                    access: config.as_ref().map(|c| c.access).unwrap_or_default(),
                    plan: config.as_ref().is_some_and(|c| c.plan),
                    code_mode: false,
                    zeron_mcp_only: false,
                    resume: None,
                    attachments: Vec::new(),
                    worktree: None,
                    env: Default::default(),
                    extra_mcp: Vec::new(),
                    system_instructions: None,
                    disable_native_subagents: false,
                };
                let id = self
                    .zeron
                    .queue_command(
                        &chat.id,
                        &SessionCommandPayload::Run {
                            request,
                            message_id: new_message_id.clone(),
                        },
                    )
                    .await?;
                (id, new_message_id)
            }
            "steer" => {
                let id = self
                    .zeron
                    .queue_command(
                        &chat.id,
                        &SessionCommandPayload::Steer {
                            prompt: text,
                            message_id: Some(new_message_id.clone()),
                        },
                    )
                    .await?;
                (id, new_message_id)
            }
            _ => {
                let id = self
                    .zeron
                    .queue_message(&chat.id, &text, Some(&new_message_id))
                    .await?;
                (id.clone(), id)
            }
        };
        Ok(Delivered {
            receipt: json!({
                "delivery": chosen,
                "id": id,
                "chatStatusAtSend": status,
            }),
            message_id,
        })
    }

    async fn await_pending_turn(
        &self,
        chat: &Chat,
        pending: Arc<PendingTurn>,
        timeout: Duration,
    ) -> anyhow::Result<Value> {
        let turn = self
            .await_turn(
                chat,
                pending.baseline.as_ref(),
                true,
                timeout,
                pending.start.clone(),
            )
            .await?;
        if turn["timedOut"] == false {
            let mut turns = self.pending_turns.lock().await;
            if turns
                .get(&chat.id)
                .is_some_and(|p| Arc::ptr_eq(p, &pending))
            {
                turns.remove(&chat.id);
            }
        }
        Ok(turn)
    }

    async fn await_turn(
        &self,
        chat: &Chat,
        baseline: Option<&Session>,
        expect_turn: bool,
        timeout: Duration,
        start: TurnStart,
    ) -> anyhow::Result<Value> {
        let _wait_guard = self.enter_blocking_wait();
        let deadline = Instant::now() + timeout;
        let (mut outcome, session) = self
            .zeron
            .wait_for_turn(chat, baseline, expect_turn, timeout)
            .await?;
        let mut pending_input = None;
        let mut replies: Vec<RenderedMessage> = Vec::new();
        let mut follow = None;
        let mut transcript_error: Option<String> = None;
        let mut failing_since: Option<Instant> = None;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                if outcome == TurnOutcome::Completed && expect_turn && transcript_error.is_none() {
                    outcome = TurnOutcome::TimedOut;
                }
                break;
            }
            let next = tokio::time::timeout(remaining, async {
                if follow.is_none() {
                    follow = Some(
                        self.zeron
                            .follow_transcript(&chat.id, Some(&chat.device_id), start.window())
                            .await?,
                    );
                }
                match follow.as_mut() {
                    Some(follow) => follow.next().await,
                    None => Ok(()),
                }
            })
            .await;
            match next {
                Err(_) => continue,
                Ok(Err(error)) => {
                    if follow.take().is_some_and(|f: TranscriptFollow| f.opened()) {
                        tokio::time::sleep(Duration::from_millis(300).min(remaining)).await;
                        continue;
                    }
                    transcript_error = Some(format!("{error:#}"));
                    let since = *failing_since.get_or_insert_with(Instant::now);
                    if !expect_turn
                        || outcome != TurnOutcome::Completed
                        || since.elapsed() >= FOLLOW_GRACE
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(300).min(remaining)).await;
                    continue;
                }
                Ok(Ok(())) => {
                    transcript_error = None;
                    failing_since = None;
                }
            }
            let Some(view) = follow.as_ref().map(|f| f.view()) else {
                continue;
            };
            pending_input = view.info.pending_input.map(|p| json!(p));
            replies = render_entries(&view.entries, RenderOptions::default())
                .into_iter()
                .filter(|m| m.role == cielon_doc::MessageRole::Assistant)
                .collect();
            if !expect_turn
                || outcome != TurnOutcome::Completed
                || replies
                    .iter()
                    .any(|m| m.status != Some(cielon_doc::MessageStatus::Streaming))
            {
                break;
            }
        }
        let now = chrono::Utc::now();
        let status = cielon_proto::view::display_status(chat, session.as_ref(), now);
        let stale = session
            .as_ref()
            .is_some_and(|s| cielon_proto::view::session_stale(s, now));
        let mut turn = json!({
            "outcome": outcome,
            "status": status,
            "sessionStatus": session.as_ref().map(|s| s.status),
            "lastTurnOutcome": session.as_ref().and_then(|s| s.last_turn_outcome),
            "statusStale": stale,
            "terminalActivity": session.as_ref().and_then(|s| s.terminal_activity.as_ref()),
            "timedOut": outcome == TurnOutcome::TimedOut,
            "pendingInput": if stale { None } else { pending_input },
            "replies": replies,
        });
        if let Some(error) = transcript_error {
            turn["transcriptError"] = json!(error);
        }
        Ok(turn)
    }
}

fn default_harness(harnesses: &[HarnessInfo]) -> anyhow::Result<HarnessId> {
    let real = |h: &&HarnessInfo| h.id != HarnessId::Mock;
    harnesses
        .iter()
        .find(|h| h.id == HarnessId::ClaudeCode && h.connected())
        .or_else(|| harnesses.iter().filter(real).find(|h| h.connected()))
        .or_else(|| {
            harnesses
                .iter()
                .find(|h| h.id == HarnessId::ClaudeCode && h.available())
        })
        .or_else(|| {
            harnesses
                .iter()
                .find(|h| h.available() && h.id != HarnessId::Mock)
        })
        .map(|h| h.id)
        .ok_or_else(|| {
            anyhow::anyhow!("no harness is available on this device (see list_harnesses)")
        })
}

fn promote_batch_auto_writers(
    requests: &mut [Result<CreateChatArgs, serde_json::Error>],
    origin_is_navigator: bool,
    boards: &std::collections::HashMap<Option<String>, Option<cielon_proto::MissionBoard>>,
    preset: Option<&cielon_proto::CrewPreset>,
) {
    let mut local_writer_indices: Vec<usize> = Vec::new();
    for (idx, item) in requests.iter().enumerate() {
        let Ok(args) = item else {
            continue;
        };
        if !matches!(args.kind, None | Some(ChatKind::Subagent)) {
            continue;
        }
        if args.cloud == Some(true) || args.sub_navigator {
            continue;
        }
        if args
            .reuse_worktree_of
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        if args
            .cwd
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            continue;
        }
        if args
            .sandbox
            .as_deref()
            .and_then(|raw| parse_enum::<SandboxLevel>("sandbox", raw).ok())
            == Some(SandboxLevel::ReadOnly)
        {
            continue;
        }
        let parent_key = args
            .parent
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        let board_task = args.task_id.as_deref().and_then(|tid| {
            boards
                .get(&parent_key)
                .and_then(|b| b.as_ref())
                .and_then(|b| b.task(tid))
        });
        let effective_role = args
            .role
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| board_task.map(|t| t.effective_role_name()));
        if effective_role
            .map(cielon_proto::MissionRole::parse_with_name)
            .is_some_and(|(role, _)| role.is_read_only())
        {
            continue;
        }
        let role_for_preset = effective_role.unwrap_or("implementer");
        let effective_isolation = args
            .isolation
            .or_else(|| {
                board_task.and_then(|t| {
                    (t.isolation != cielon_proto::TaskIsolation::Auto
                        && !(t.isolation == cielon_proto::TaskIsolation::Cloud
                            && args.cloud == Some(false)))
                    .then_some(t.isolation)
                })
            })
            .or_else(|| {
                preset
                    .and_then(|p| p.role_spec(role_for_preset))
                    .and_then(|spec| {
                        (spec.default_isolation != cielon_proto::TaskIsolation::Auto
                            && !(spec.default_isolation == cielon_proto::TaskIsolation::Cloud
                                && args.cloud == Some(false)))
                        .then_some(spec.default_isolation)
                    })
            });
        if matches!(
            effective_isolation,
            Some(
                cielon_proto::TaskIsolation::Shared
                    | cielon_proto::TaskIsolation::Remote
                    | cielon_proto::TaskIsolation::Cloud
            )
        ) {
            continue;
        }
        if !origin_is_navigator
            && !matches!(
                effective_isolation,
                Some(cielon_proto::TaskIsolation::Auto | cielon_proto::TaskIsolation::Worktree)
            )
        {
            continue;
        }
        local_writer_indices.push(idx);
    }

    if local_writer_indices.len() >= 2 {
        for idx in local_writer_indices {
            if let Ok(args) = &mut requests[idx]
                && matches!(args.isolation, None | Some(cielon_proto::TaskIsolation::Auto))
            {
                args.isolation = Some(cielon_proto::TaskIsolation::Worktree);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cielon::Origin;
    use async_trait::async_trait;
    use futures::StreamExt;
    use std::sync::Mutex;
    use cielon_rpc::{RpcError, RpcReply, RpcService, memory_client, methods};

    #[derive(Default)]
    struct World {
        writes: Mutex<Vec<(String, Value)>>,
        handed: Mutex<Vec<Value>>,
        dispatch_barrier: Option<tokio::sync::Barrier>,
        beta_parent: Option<String>,
        deep: bool,
        accounts: Option<Value>,
        remote_accounts: Option<Value>,
        beta_remote: bool,
        remote_dark: bool,
        extra_chats: Vec<Value>,
        catalog_error: Option<&'static str>,
        reads: Mutex<Vec<(String, Value)>>,
        stats: Option<Value>,
        mission_board: Mutex<Option<cielon_proto::MissionBoard>>,
        retry_limit: Option<u32>,
        sessions: Vec<Value>,
        steered_active_turn: Option<bool>,
        upsert_conflict_once: Mutex<Option<cielon_proto::MissionBoard>>,
        provision_worktree_reply: Option<(String, String)>,
        devices_error: bool,
        cloud_device: bool,
        cloud_harnesses: Option<Value>,
        cloud_accounts: Option<Value>,
        queued_for_slot: bool,
        crew_reply: Option<Value>,
    }

    fn stream(item: Value) -> RpcReply {
        RpcReply::Stream(futures::stream::iter(vec![item]).boxed())
    }

    #[async_trait]
    impl RpcService for World {
        async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
            if matches!(
                method,
                methods::LIST_HARNESSES | methods::LIST_MODELS | methods::LIST_AGENT_ACCOUNTS
            ) {
                self.reads
                    .lock()
                    .unwrap()
                    .push((method.into(), params.clone()));
                if self.catalog_error == Some(method) {
                    return Err(RpcError::Failed("catalog unavailable".into()));
                }
            }
            let remote = params["targetDeviceId"] == "dev-remote";
            let cloud_target = params["targetDeviceId"] == "cloud-acct";
            if remote && self.remote_dark && method != methods::LIST_HARNESSES {
                self.reads
                    .lock()
                    .unwrap()
                    .push((method.into(), params.clone()));
                return Err(RpcError::Transport(
                    "peer dev-remote: device is offline (no recent presence)".into(),
                ));
            }
            Ok(match method {
                methods::LOCAL_DEVICE => RpcReply::Value(json!({ "deviceId": "dev-local" })),
                methods::ENGINE_INFO => RpcReply::Value(json!({
                    "deviceId": "dev-local", "workspaceScope": "local"
                })),
                methods::WATCH_DEVICES => {
                    if self.devices_error {
                        return Err(RpcError::Failed("device registry unavailable".into()));
                    }
                    let mut devs = vec![
                        json!({"id": "dev-local", "name": "Laptop", "platform": "linux", "lastSeenAt": null}),
                        json!({"id": "dev-remote", "name": "Worker", "platform": "linux", "lastSeenAt": null}),
                    ];
                    if self.cloud_device {
                        devs.push(json!({
                            "id": "cloud-acct", "name": "Cloud", "platform": "cloud",
                            "lastSeenAt": null, "capabilities": [cielon_proto::CLOUD_ACCOUNT_CAPABILITY]
                        }));
                    }
                    stream(Value::Array(devs))
                }
                methods::WATCH_SPACES => stream(json!([{
                    "id": "space-1", "deviceId": "dev-local", "path": "/repo/comet",
                    "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z"
                }, {
                    "id": "space-remote", "deviceId": "dev-remote", "path": "/repo/comet",
                    "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z"
                }, {
                    "id": "space-unique", "deviceId": "dev-remote", "path": "/repo/unique",
                    "gitDetected": true, "createdAt": "2026-09-01T00:00:00Z"
                }])),
                methods::WATCH_CHATS => {
                    let mut chats = json!([
                    {
                        "id": "chat-alpha-1", "deviceId": "dev-local", "title": "Alpha",
                        "archived": false, "spaceId": "space-1",
                        "config": { "harness": "claude-code", "model": "opus", "reasoning": null, "sandbox": "workspace-write" },
                        "createdAt": "2026-09-01T00:00:00Z"
                    },
                    {
                        "id": "chat-beta-2", "deviceId": if self.beta_remote { "dev-remote" } else { "dev-local" }, "title": "Beta",
                        "parentChatId": self.beta_parent,
                        "archived": false, "spaceId": "space-1",
                        "createdAt": "2026-09-02T00:00:00Z"
                    }
                    ]);
                    if self.deep {
                        for (id, title, parent) in [
                            ("chat-gamma-3", "Gamma", "chat-beta-2"),
                            ("chat-delta-4", "Delta", "chat-gamma-3"),
                        ] {
                            chats.as_array_mut().unwrap().push(json!({
                                "id": id, "deviceId": "dev-local", "title": title,
                                "parentChatId": parent, "archived": false, "spaceId": "space-1",
                                "createdAt": "2026-09-03T00:00:00Z"
                            }));
                        }
                    }
                    chats
                        .as_array_mut()
                        .unwrap()
                        .extend(self.extra_chats.clone());
                    stream(chats)
                }
                methods::LIST_AGENT_ACCOUNTS if cloud_target && self.cloud_accounts.is_some() => {
                    RpcReply::Value(self.cloud_accounts.clone().unwrap())
                }
                methods::LIST_AGENT_ACCOUNTS if remote && self.remote_accounts.is_some() => {
                    RpcReply::Value(self.remote_accounts.clone().unwrap())
                }
                methods::LIST_AGENT_ACCOUNTS if self.accounts.is_some() && !remote && !cloud_target => {
                    RpcReply::Value(self.accounts.clone().unwrap())
                }
                methods::WATCH_SESSIONS => stream(json!(self.sessions)),
                methods::REGISTER_DELEGATED_TASK => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    let steer_req = params["steer"] == true;
                    let steered_active = self.steered_active_turn.unwrap_or(steer_req);
                    if let Some(limit) = self.retry_limit
                        && !steered_active
                        && let Some(board) = self.mission_board.lock().unwrap().as_mut()
                        && let Some(child_id) = params["childChatId"].as_str()
                        && let Some(task) = board
                            .tasks
                            .iter()
                            .find(|t| t.worker_chat_id.as_deref() == Some(child_id))
                    {
                        let eff_limit = if task.max_attempts > 0 {
                            task.max_attempts
                        } else {
                            limit
                        };
                        if task.attempts >= eff_limit {
                            board.status = cielon_proto::MissionStatus::PausedGuardrail;
                            board.pause_reason = Some(cielon_proto::MissionPauseReason::RetryLimit {
                                task_id: task.id.clone(),
                                attempts: task.attempts,
                            });
                            return Err(RpcError::Failed(format!(
                                "Navigator paused by guardrail (RetryLimit: attempts={})",
                                task.attempts
                            )));
                        }
                    }
                    RpcReply::Value(json!({
                        "taskId": format!("task-{}", params["childChatId"].as_str().unwrap()),
                        "parentChatId": params["chatId"], "parentTurnId": "turn",
                        "childChatId": params["childChatId"], "targetDeviceId": "dev-local",
                        "messageId": params["messageId"], "harness": "claude-code", "title": "T",
                        "mode": params["mode"], "status": "queued",
                        "awaitingSlot": self.queued_for_slot,
                        "steeredActiveTurn": steered_active,
                        "queuedForSlot": self.queued_for_slot,
                        "createdAt": "2026-09-01T00:00:00Z", "updatedAt": "2026-09-01T00:00:00Z",
                    }))
                }
                methods::NOTE_HANDED => {
                    self.handed.lock().unwrap().push(params.clone());
                    RpcReply::Value(json!({ "ok": true }))
                }
                methods::UPDATE_DELEGATED_TASK => {
                    self.writes.lock().unwrap().push((method.into(), params.clone()));
                    RpcReply::Value(json!({ "ok": params["taskId"] != "nope" }))
                }
                methods::LIST_DELEGATED_TASKS => RpcReply::Value(json!([{
                    "taskId": "t1", "parentChatId": "chat-alpha-1", "parentTurnId": "turn",
                    "childChatId": "chat-beta-2", "targetDeviceId": "dev-remote", "messageId": "m",
                    "harness": "codex", "title": "Beta", "mode": "async", "status": "running",
                    "createdAt": "2026-09-01T00:00:00Z", "updatedAt": "2026-09-01T00:00:00Z",
                    "cohort": "open", "unreachable": true,
                }])),
                methods::GET_MISSION_BOARD => {
                    let mut guard = self.mission_board.lock().unwrap();
                    let board = guard.get_or_insert_with(|| cielon_proto::MissionBoard {
                        tasks: vec![cielon_proto::MissionTask {
                            id: "scout-task".into(),
                            role: cielon_proto::MissionRole::Scout,
                            ..Default::default()
                        }],
                        ..Default::default()
                    });
                    RpcReply::Value(json!({ "board": board.clone() }))
                }
                methods::UPSERT_MISSION_BOARD => {
                    if let Some(concurrent) = self.upsert_conflict_once.lock().unwrap().take() {
                        *self.mission_board.lock().unwrap() = Some(concurrent);
                        return Err(RpcError::Failed(
                            "MISSION_BOARD_CONFLICT: concurrent update".into(),
                        ));
                    }
                    let mut board: cielon_proto::MissionBoard =
                        serde_json::from_value(params["board"].clone()).unwrap();
                    let mut guard = self.mission_board.lock().unwrap();
                    if let Some(expected_raw) = params.get("expectedUpdatedAt")
                        && !expected_raw.is_null()
                    {
                        let expected: chrono::DateTime<chrono::Utc> =
                            serde_json::from_value(expected_raw.clone()).unwrap();
                        if guard.as_ref().map(|b| b.updated_at) != Some(expected) {
                            return Err(RpcError::Failed(
                                "MISSION_BOARD_CONFLICT: expectedUpdatedAt mismatch".into(),
                            ));
                        }
                    }
                    if let Some(prev) = guard.as_ref()
                        && board.updated_at <= prev.updated_at
                    {
                        board.updated_at = prev.updated_at + chrono::Duration::nanoseconds(1);
                    }
                    *guard = Some(board.clone());
                    RpcReply::Value(json!({"ok": true, "board": board}))
                }
                methods::LIST_CREW => RpcReply::Value(
                    self.crew_reply.clone().unwrap_or_else(|| {
                        json!({
                            "preset": {"id":"auto-crew","name":"Auto","roles":[
                                {"role":"tester","workerAccess":"full-access"},
                                {"role":"reviewer","workerAccess":"full-access"},
                                {"role":"ui-and-visual-specialist","workerAccess":"full-access","defaultIsolation":"worktree"}
                            ]},
                            "maxDepth":2,"workerAccess":"inherit",
                            "harnesses":[{"harness":"claude-code","connected":true,"headroom":"healthy"}]
                        })
                    }),
                ),
                methods::LIST_HARNESSES if cloud_target && self.cloud_harnesses.is_some() => {
                    RpcReply::Value(self.cloud_harnesses.clone().unwrap())
                }
                methods::LIST_HARNESSES if remote => RpcReply::Value(json!([
                    {"id":"codex", "name":"Remote Codex", "installed":true},
                    {"id":"cursor", "name":"Disabled Cursor", "installed":true, "enabled":false}
                ])),
                methods::LIST_HARNESSES => RpcReply::Value(json!([
                    { "id": "claude-code", "name": "Claude Code", "supportsSteering": true,
                      "steeringMode": "step-boundary", "reasoningLevels": [], "installed": true, "enabled": true,
                      "accessModes": ["supervised", "auto-accept-edits", "full-access"], "supportsPlan": true },
                    { "id": "codex", "name": "Codex", "supportsSteering": true,
                      "steeringMode": "turn-boundary", "reasoningLevels": [], "installed": false, "enabled": true }
                ])),
                methods::LIST_MODELS if remote => RpcReply::Value(json!([
                    {"id":"remote-model", "label":"Remote model"}
                ])),
                methods::LIST_MODELS => RpcReply::Value(json!([
                    { "id": "opus", "label": "Opus" }, { "id": "sonnet", "label": "Sonnet" }
                ])),
                methods::WATCH_DOC_MESSAGES => stream(json!({ "reset": [
                    { "id": "u1", "role": "user", "createdAt": 1, "deviceId": "dev-local",
                      "parts": [{ "kind": "text", "id": "t", "text": "hi" }] },
                    { "id": "a1", "role": "assistant", "createdAt": 2, "deviceId": "dev-local",
                      "status": "complete",
                      "parts": [{ "kind": "text", "id": "t", "text": "hello back" }] }
                ]})),
                methods::PUBLISH_VISUAL => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params.clone()));
                    RpcReply::Value(json!({ "id": "v:1", "title": params["title"] }))
                }
                methods::PUBLISH_IMAGE => {
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params.clone()));
                    RpcReply::Value(json!({ "id": "img:1", "name": params["name"] }))
                }
                methods::MUTATE | methods::QUEUE_COMMAND | methods::QUEUE_MESSAGE => {
                    let cloud_create = method == methods::MUTATE
                        && params["op"] == "createChat"
                        && params["cloud"] == true;
                    let wt_create = method == methods::MUTATE
                        && params["op"] == "createChat"
                        && params["isolation"] == "worktree";
                    self.writes
                        .lock()
                        .unwrap()
                        .push((method.to_owned(), params));
                    if cloud_create {
                        return Ok(RpcReply::Value(json!({
                            "ok": true, "deviceId": "cloud-child", "cwd": "/home/user/app",
                        })));
                    }
                    if wt_create
                        && let Some((wt_id, wt_path)) = &self.provision_worktree_reply
                    {
                        return Ok(RpcReply::Value(json!({
                            "ok": true,
                            "deviceId": "dev-local",
                            "cwd": wt_path,
                            "branch": "cielon/wt-1",
                            "worktreeId": wt_id,
                            "newlyProvisionedWorktree": true,
                            "baseCommit": "abc1234",
                        })));
                    }
                    if method == methods::QUEUE_COMMAND
                        && let Some(barrier) = &self.dispatch_barrier
                    {
                        barrier.wait().await;
                    }
                    RpcReply::Value(json!({ "commandId": "cmd-1", "id": "q-1" }))
                }
                methods::DEVICE_STATS if self.stats.is_some() => {
                    self.reads
                        .lock()
                        .unwrap()
                        .push((method.into(), params.clone()));
                    RpcReply::Value(self.stats.clone().unwrap_or_default())
                }
                other => return Err(RpcError::UnknownMethod(other.into())),
            })
        }
    }

    fn tools(world: Arc<World>, origin: Origin) -> Tools {
        let client = memory_client(world);
        Tools::new(Arc::new(Zeron::with_client(client, origin)))
    }

    #[tokio::test]
    async fn compact_calls_report_the_canonical_server_for_both_tool_names() {
        let origin = Origin {
            chat_id: Some("chat-99".into()),
            compact_bridge: true,
            ..Default::default()
        };
        let (sent, received) = std::sync::mpsc::channel();
        let bridge = tools(Arc::new(World::default()), origin)
            .with_dispatch_observer(Arc::new(move |_, dispatch| sent.send(dispatch).unwrap()));
        for (name, kind) in [(CIELON_CALL, "cielon"), (ZERON_CALL, "zeron")] {
            assert!(bridge.has(name));
            bridge
                .call_mcp(name, json!({ "kind": kind, "tool": "whoami" }))
                .await
                .unwrap();
            let dispatch = received.try_recv().unwrap();
            assert_eq!(dispatch.server, "cielon");
            assert_eq!(dispatch.tool, "whoami");
            for nested in [CIELON_DISCOVER, CIELON_CALL, ZERON_DISCOVER, ZERON_CALL] {
                assert!(bridge.has(nested));
                let err = bridge.call(name, json!({ "tool": nested })).await.unwrap_err();
                assert!(err.contains("recursively"));
            }
        }
    }

    #[tokio::test]
    async fn catalog_is_well_formed() {
        let defs = catalog();
        let mut names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), defs.len(), "tool names must be unique");
        for def in &defs {
            assert_eq!(def.input_schema["type"], "object", "{}", def.name);
            assert!(!def.description.is_empty());
        }
    }

    #[tokio::test]
    async fn device_stats_asks_the_chosen_device_and_names_it() {
        let def = catalog().into_iter().find(|d| d.name == DEVICE_STATS).expect("listed");
        assert_eq!(def.input_schema["properties"]["device"]["type"], "string");
        assert!(def.input_schema.get("required").is_none(), "device is optional");

        let stats = json!({
            "os": { "name": "Darwin", "arch": "arm64" },
            "memory": { "totalBytes": 34359738368u64, "availableBytes": null },
            "zeron": { "engineVersion": "0.2.139" }
        });
        let world = Arc::new(World { stats: Some(stats.clone()), ..Default::default() });
        let tools = tools(world.clone(), Origin::default());
        assert!(tools.has(DEVICE_STATS));

        let local = tools.call(DEVICE_STATS, json!({})).await.unwrap();
        assert_eq!(local["device"], json!({ "id": "dev-local", "name": "Laptop", "local": true }));
        assert_eq!(local["stats"], stats, "the report passes through as is, nulls kept");
        let remote = tools.call(DEVICE_STATS, json!({ "device": "worker" })).await.unwrap();
        assert_eq!(remote["device"], json!({ "id": "dev-remote", "name": "Worker", "local": false }));
        let reads = world.reads.lock().unwrap().clone();
        let targets: Vec<&Value> = reads
            .iter()
            .filter(|(m, _)| m == methods::DEVICE_STATS)
            .map(|(_, p)| &p["targetDeviceId"])
            .collect();
        assert_eq!(targets, [&Value::Null, &json!("dev-remote")]);

        let error = tools.call(DEVICE_STATS, json!({ "device": "someone-elses" })).await.unwrap_err();
        assert!(error.contains("no device matches"), "{error}");
        assert_eq!(world.reads.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn device_stats_says_when_a_device_is_away_or_this_engine_is_old() {
        let dark = Arc::new(World { stats: Some(json!({})), remote_dark: true, ..Default::default() });
        let error = tools(dark, Origin::default())
            .call(DEVICE_STATS, json!({ "device": "dev-remote" }))
            .await
            .unwrap_err();
        assert!(error.contains("offline"), "{error}");

        let old = Arc::new(World::default());
        let error = tools(old, Origin::default()).call(DEVICE_STATS, json!({})).await.unwrap_err();
        assert!(error.contains("too old to report stats"), "{error}");
    }

    #[test]
    fn the_show_visual_example_passes_its_own_check() {
        let start = SHOW_VISUAL_GUIDE.find("local s = ui.state").unwrap();
        let end = start
            + SHOW_VISUAL_GUIDE[start..]
                .find("\n\nCielon runs the script")
                .unwrap();
        let report = cielon_visual::check(&SHOW_VISUAL_GUIDE[start..end], 1).unwrap();
        assert_eq!(report.interactions, 2, "both tabs");
    }

    #[tokio::test]
    async fn show_visual_is_offered_only_inside_a_chat() {
        let world = Arc::new(World::default());
        let outside = tools(world.clone(), Origin::default());
        assert!(!outside.has("show_visual"));
        assert!(
            outside
                .call(
                    "show_visual",
                    json!({ "script": "return ui.text 'x'", "title": "x" })
                )
                .await
                .is_err()
        );

        let inside = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        assert!(inside.has("show_visual"));
        for name in cielon_visual::TOKEN_NAMES {
            assert!(SHOW_VISUAL_GUIDE.contains(name), "{name}");
        }
        let guide = inside
            .call("show_visual", json!({ "guide": true }))
            .await
            .unwrap();
        assert_eq!(guide["guide"], SHOW_VISUAL_GUIDE);
        let total_bytes = serde_json::to_vec(&inside.list_all().await).unwrap().len();
        assert!(
            total_bytes < 48_000,
            "cielon tools/list payload is {total_bytes} bytes — keep under 48 KB for eager-budget headroom"
        );
        let shown = inside
            .call(
                "show_visual",
                json!({ "script": "return ui.text 'chart'", "title": "Chart" }),
            )
            .await
            .unwrap();
        assert_eq!(shown["visual"]["title"], "Chart");
        let writes = world.writes.lock().unwrap();
        let (method, params) = writes.last().unwrap();
        assert_eq!(method, methods::PUBLISH_VISUAL);
        assert_eq!(params["chatId"], "chat-alpha-1");
        assert_eq!(params["script"], "return ui.text 'chart'");
    }

    #[tokio::test]
    async fn show_image_sends_the_file_only_from_inside_a_chat() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("before.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\nfixture").unwrap();
        let path = file.to_string_lossy().into_owned();
        let world = Arc::new(World::default());
        let outside = tools(world.clone(), Origin::default());
        assert!(!outside.has("show_image"));
        assert!(!outside.has("wait_on_background"), "a wait is a chat's agent's to say");
        assert!(
            outside
                .call("show_image", json!({ "path": path }))
                .await
                .is_err()
        );

        let inside = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: Some("dev-local".into()),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                ..Default::default()
            },
        );
        assert!(inside.has("show_image"));
        assert!(!inside.has("wait_on_background"));
        let shown = inside
            .call("show_image", json!({ "path": path }))
            .await
            .unwrap();
        assert_eq!(shown["image"]["name"], "before.png");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::PUBLISH_IMAGE);
            assert_eq!(params["chatId"], "chat-alpha-1");
            let data = base64::engine::general_purpose::STANDARD
                .decode(params["data"].as_str().unwrap())
                .unwrap();
            assert_eq!(data, b"\x89PNG\r\n\x1a\nfixture");
        }

        let missing = inside
            .call("show_image", json!({ "path": "missing.png" }))
            .await
            .unwrap_err();
        assert!(missing.contains("can't read missing.png"), "{missing}");
        let huge = dir.path().join("huge.png");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(cielon_proto::IMAGE_MAX_BYTES as u64 + 1)
            .unwrap();
        let error = inside
            .call("show_image", json!({ "path": huge.to_string_lossy() }))
            .await
            .unwrap_err();
        assert!(error.contains("over 10 MB"), "{error}");
        assert_eq!(
            world.writes.lock().unwrap().len(),
            1,
            "nothing else was sent"
        );
    }

    #[tokio::test]
    async fn show_image_and_show_visual_confine_reads_to_cwd() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let inside_file = workspace.path().join("ok.png");
        let outside_file = outside.path().join("secret.png");
        std::fs::write(&inside_file, b"\x89PNG\r\n\x1a\ninside").unwrap();
        std::fs::write(&outside_file, b"\x89PNG\r\n\x1a\nsecret").unwrap();

        let world = Arc::new(World::default());

        // Missing or empty cwd must fail closed.
        for bad_cwd in [None, Some(String::new()), Some("   ".to_owned())] {
            let no_cwd = tools(
                world.clone(),
                Origin {
                    chat_id: Some("chat-alpha-1".into()),
                    device_id: Some("dev-local".into()),
                    cwd: bad_cwd,
                    ..Default::default()
                },
            );
            let err = no_cwd
                .call(
                    "show_image",
                    json!({ "path": inside_file.to_string_lossy() }),
                )
                .await
                .unwrap_err();
            assert!(err.contains("working directory"), "{err}");
            let err = no_cwd
                .call(
                    "show_visual",
                    json!({
                        "title": "T",
                        "script": "return ui.text 'x'",
                        "assets": { "ok.png": inside_file.to_string_lossy() },
                    }),
                )
                .await
                .unwrap_err();
            assert!(err.contains("working directory"), "{err}");
        }

        let confined = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: Some("dev-local".into()),
                cwd: Some(workspace.path().to_string_lossy().into_owned()),
                ..Default::default()
            },
        );

        // Relative and absolute files inside cwd succeed.
        confined
            .call("show_image", json!({ "path": "ok.png" }))
            .await
            .unwrap();
        confined
            .call(
                "show_visual",
                json!({
                    "title": "T",
                    "script": "return ui.text 'x'",
                    "assets": { "ok.png": "ok.png" },
                }),
            )
            .await
            .unwrap();

        // Absolute path outside cwd is rejected.
        let err = confined
            .call(
                "show_image",
                json!({ "path": outside_file.to_string_lossy() }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("outside the workspace"), "{err}");
        let err = confined
            .call(
                "show_visual",
                json!({
                    "title": "T",
                    "script": "return ui.text 'x'",
                    "assets": { "secret.png": outside_file.to_string_lossy() },
                }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("outside the workspace"), "{err}");

        // Relative traversal outside cwd is rejected.
        let outside_name = outside.path().file_name().unwrap().to_string_lossy();
        let traversal = format!("../{outside_name}/secret.png");
        assert!(
            confined
                .call("show_image", json!({ "path": traversal }))
                .await
                .is_err()
        );
        assert!(
            confined
                .call(
                    "show_visual",
                    json!({
                        "title": "T",
                        "script": "return ui.text 'x'",
                        "assets": { "secret.png": traversal },
                    }),
                )
                .await
                .is_err()
        );

        // Directory is rejected.
        assert!(
            confined
                .call("show_image", json!({ "path": "." }))
                .await
                .is_err()
        );

        // Symlink inside cwd pointing outside cwd is rejected; symlink staying inside succeeds.
        #[cfg(unix)]
        {
            let escape_link = workspace.path().join("escape.png");
            std::os::unix::fs::symlink(&outside_file, &escape_link).unwrap();
            let err = confined
                .call("show_image", json!({ "path": "escape.png" }))
                .await
                .unwrap_err();
            assert!(err.contains("outside the workspace"), "{err}");
            let err = confined
                .call(
                    "show_visual",
                    json!({
                        "title": "T",
                        "script": "return ui.text 'x'",
                        "assets": { "escape.png": "escape.png" },
                    }),
                )
                .await
                .unwrap_err();
            assert!(err.contains("outside the workspace"), "{err}");

            let safe_link = workspace.path().join("alias.png");
            std::os::unix::fs::symlink(&inside_file, &safe_link).unwrap();
            confined
                .call("show_image", json!({ "path": "alias.png" }))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn list_and_read_chats() {
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let listed = tools.call("list_chats", json!({})).await.unwrap();
        assert_eq!(listed["total"], 2);
        assert_eq!(listed["chats"][0]["title"], "Beta");
        assert_eq!(listed["chats"][1]["project"]["name"], "comet");
        assert_eq!(listed["chats"][1]["status"], "idle");

        let read = tools
            .call("read_chat", json!({ "chat": "alpha" }))
            .await
            .unwrap();
        assert_eq!(read["total"], 2);
        assert_eq!(read["messages"][1]["text"], "hello back");

        let read = tools
            .call("read_chat", json!({ "chat": "chat-alpha", "limit": 1 }))
            .await
            .unwrap();
        assert_eq!(read["returned"], 1);
        assert_eq!(read["olderRemaining"], 1);
        assert_eq!(read["messages"][0]["id"], "a1");
    }

    #[tokio::test]
    async fn send_attributes_and_refuses_self() {
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                device_id: Some("dev-local".into()),
                ..Default::default()
            },
        );
        let err = tools
            .call("send_message", json!({ "chat": "beta", "text": "loop" }))
            .await
            .unwrap_err();
        assert!(err.contains("own chat"), "{err}");

        let sent = tools
            .call(
                "send_message",
                json!({ "chat": "alpha", "text": "please review" }),
            )
            .await
            .unwrap();
        assert_eq!(sent["sent"]["delivery"], "run");
        let writes = world.writes.lock().unwrap();
        let (method, params) = writes.last().expect("a queued command");
        assert_eq!(method, methods::QUEUE_COMMAND);
        assert_eq!(params["chatId"], "chat-alpha-1");
        assert_eq!(params["command"]["kind"], "run");
        let prompt = params["command"]["request"]["prompt"].as_str().unwrap();
        assert!(
            prompt.starts_with("[Message from Cielon chat Beta (chat-bet)"),
            "{prompt}"
        );
        assert!(prompt.ends_with("please review"));
        assert!(prompt.contains("tool, chat chat-beta-2.]"), "{prompt}");
        assert_eq!(params["command"]["request"]["cwd"], "/repo/comet");
        assert_eq!(params["command"]["request"]["harness"], "claude-code");
        assert_eq!(params["command"]["request"]["model"], "opus");
    }

    #[tokio::test]
    async fn replies_use_the_full_id_with_multiple_voice_orchestrators() {
        let first = "voice-orchestrator-11111111-1111-4111-8111-111111111111";
        let second = "voice-orchestrator-22222222-2222-4222-8222-222222222222";
        let world = Arc::new(World {
            extra_chats: [first, second]
                .into_iter()
                .map(|id| {
                    json!({
                        "id": id, "deviceId": "dev-local", "title": "Voice session",
                        "archived": false, "createdAt": "2026-10-01T00:00:00Z"
                    })
                })
                .collect(),
            ..Default::default()
        });
        let orchestrator = tools(
            world.clone(),
            Origin {
                chat_id: Some(second.into()),
                device_id: None,
                ..Default::default()
            },
        );
        let error = orchestrator
            .zeron
            .resolve_chat("voice-or")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("2 chats start with"), "{error}");
        orchestrator
            .call(
                "send_message",
                json!({
                    "chat": "alpha", "text": "please review"
                }),
            )
            .await
            .unwrap();
        let reply_id = {
            let writes = world.writes.lock().unwrap();
            let prompt = writes.last().unwrap().1["command"]["request"]["prompt"]
                .as_str()
                .unwrap();
            prompt
                .split_once("tool, chat ")
                .unwrap()
                .1
                .split_once(".]\n\n")
                .unwrap()
                .0
                .to_owned()
        };
        assert_eq!(reply_id, second);
        let worker = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: None,
                ..Default::default()
            },
        );
        worker
            .call(
                "send_message",
                json!({
                    "chat": reply_id, "text": "review complete"
                }),
            )
            .await
            .unwrap();
        let writes = world.writes.lock().unwrap();
        assert_eq!(writes.last().unwrap().1["chatId"], second);
    }

    #[tokio::test]
    async fn auto_steers_busy_chats_even_at_turn_boundaries_or_after_long_quiet_tools() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        let chats = tools.zeron.chats().await.unwrap();
        let session = Session {
            chat_id: chats[0].id.clone(),
            device_id: "dev-local".into(),
            status: SessionStatus::Working,
            started_at: None,
            updated_at: chrono::Utc::now() - chrono::Duration::minutes(10),
            last_completed_turn: None,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
            waiting: None,
            blocked_on_wait: false,
        };
        let sent = tools
            .deliver(
                &chats[0],
                None,
                &[],
                Some(&session),
                "follow up".into(),
                "auto",
                "m1".into(),
            )
            .await
            .unwrap();
        assert_eq!(sent.receipt["delivery"], "steer");
        let writes = world.writes.lock().unwrap();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].0, methods::QUEUE_COMMAND);
        assert_eq!(writes[0].1["command"]["kind"], "steer");
    }

    #[tokio::test]
    async fn create_chat_writes_the_row_and_validates_model() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        let err = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "model": "nope" }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("not offered"), "{err}");

        let created = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "model": "sonnet", "title": "Review", "prompt": "go" }),
            )
            .await
            .unwrap();
        let chat_id = created["chatId"].as_str().unwrap().to_owned();
        let writes = world.writes.lock().unwrap();
        assert_eq!(writes.len(), 3, "createChat, renameChat, run");
        assert_eq!(writes[0].1["op"], "createChat");
        assert_eq!(writes[0].1["chatId"], chat_id);
        assert_eq!(writes[0].1["spaceId"], "space-1");
        assert!(
            writes[0].1.get("parentChatId").is_none(),
            "no origin, no parent"
        );
        assert_eq!(writes[0].1["config"]["harness"], "claude-code");
        assert_eq!(writes[0].1["config"]["model"], "sonnet");
        assert_eq!(writes[1].1["op"], "renameChat");
        assert_eq!(writes[2].0, methods::QUEUE_COMMAND);
        assert_eq!(writes[2].1["command"]["request"]["prompt"], "go");
    }

    #[tokio::test]
    async fn create_chat_records_the_origin_as_parent() {
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                device_id: None,
                ..Default::default()
            },
        );
        let created = tools
            .call("create_chat", json!({ "project": "space-1" }))
            .await
            .unwrap();
        assert_eq!(created["parentChatId"], "chat-beta-2");
        assert_eq!(
            world.writes.lock().unwrap()[0].1["parentChatId"],
            "chat-beta-2"
        );

        let created = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "parent": "Alpha" }),
            )
            .await
            .unwrap();
        assert_eq!(created["parentChatId"], "chat-alpha-1");
        let err = tools
            .call(
                "create_chat",
                json!({ "project": "space-1", "parent": "nope" }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("no chat matches"), "{err}");
    }

    fn parent_tools(world: &Arc<World>, chat: &str) -> Tools {
        tools(
            world.clone(),
            Origin {
                chat_id: Some(chat.into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        )
    }

    fn methods_written(world: &World) -> Vec<String> {
        world.writes.lock().unwrap().iter().map(|(m, _)| m.clone()).collect()
    }

    #[tokio::test]
    async fn a_delegated_chat_returns_at_once_and_is_recorded_before_its_prompt_goes() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let made = tools
            .call("create_chat", json!({ "prompt": "do it", "title": "Parser", "wake": "all" }))
            .await
            .unwrap();
        let child = made["chatId"].as_str().unwrap();
        assert_eq!(made["taskId"], format!("task-{child}"));
        assert_eq!(made["status"], "running");
        assert!(made.get("turn").is_none());
        let writes = world.writes.lock().unwrap().clone();
        let at = |method: &str| writes.iter().position(|(m, _)| m == method).unwrap();
        assert!(at(methods::REGISTER_DELEGATED_TASK) < at(methods::QUEUE_COMMAND));
        let (_, registered) = &writes[at(methods::REGISTER_DELEGATED_TASK)];
        let (_, sent) = &writes[at(methods::QUEUE_COMMAND)];
        assert_eq!(registered["chatId"], "chat-alpha-1");
        assert_eq!(registered["mode"], "async");
        assert_eq!(registered["completionWake"], "settledOnly");
        assert_eq!(registered["messageId"], sent["command"]["messageId"]);
    }

    #[tokio::test]
    async fn a_delegate_works_in_its_parents_folder_unless_told_where() {
        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id": "chat-tree-7", "deviceId": "dev-local", "title": "Tree", "archived": false,
                "spaceId": "space-1", "cwd": "/repo/comet-worktree", "createdAt": "2026-09-01T00:00:00Z",
                "config": { "harness": "claude-code", "model": null, "reasoning": null, "sandbox": "workspace-write" },
            })],
            ..Default::default()
        });
        let tools = parent_tools(&world, "chat-tree-7");
        let made = |args: Value| {
            let (tools, world) = (&tools, world.clone());
            async move {
                tools.call("create_chat", args).await.unwrap();
                let writes = world.writes.lock().unwrap();
                writes
                    .iter()
                    .rev()
                    .find(|(m, p)| m == methods::MUTATE && p["op"] == "createChat")
                    .unwrap()
                    .1
                    .clone()
            }
        };
        let here = made(json!({ "title": "x" })).await;
        assert_eq!((here["spaceId"].as_str(), here["cwd"].as_str()), (Some("space-1"), Some("/repo/comet-worktree")));
        let elsewhere = made(json!({ "title": "x", "cwd": "/tmp/y" })).await;
        assert_eq!(elsewhere["cwd"], "/tmp/y");
        let remote = made(json!({ "title": "x", "device": "dev-remote", "harness": "codex" })).await;
        assert!(remote.get("spaceId").is_none() && remote["cwd"] != "/repo/comet-worktree", "{remote}");
        let alone = made(json!({ "title": "x", "kind": "chat" })).await;
        assert!(alone.get("spaceId").is_none(), "{alone}");
    }

    #[tokio::test]
    async fn a_batch_says_which_chat_each_request_became() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let made = tools
            .call("create_chats", json!({ "requests": [{ "title": "A" }, { "title": "B", "model": "nope" }, { "title": "C" }] }))
            .await
            .unwrap();
        let mut noted: Vec<(u64, Value, Value)> = world
            .handed
            .lock()
            .unwrap()
            .iter()
            .map(|p| (p["index"].as_u64().unwrap(), p["title"].clone(), p["handedChatId"].clone()))
            .collect();
        noted.sort_by_key(|(index, ..)| *index);
        assert_eq!(noted.len(), 2, "the one refused became nothing");
        assert_eq!((noted[0].0, &noted[0].1), (0, &json!("A")));
        assert_eq!((noted[1].0, &noted[1].1), (2, &json!("C")));
        assert_eq!(noted[1].2, made["results"][2]["result"]["chatId"]);
    }

    #[tokio::test]
    async fn only_a_subagent_with_a_prompt_is_a_task_and_only_where_its_on() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        for args in [
            json!({ "title": "no prompt" }),
            json!({ "kind": "side", "prompt": "chat with them" }),
            json!({ "kind": "chat", "prompt": "on its own" }),
        ] {
            let made = tools.call("create_chat", args).await.unwrap();
            assert!(made.get("taskId").is_none(), "{made}");
        }
        let off = self::tools(
            world.clone(),
            Origin { chat_id: Some("chat-alpha-1".into()), ..Default::default() },
        );
        let made = off.call("create_chat", json!({ "prompt": "as before" })).await.unwrap();
        assert!(made.get("taskId").is_none());
        assert!(!methods_written(&world).contains(&methods::REGISTER_DELEGATED_TASK.to_owned()));
        assert!(!off.has("task_status") && !off.has("cancel_task"));
        let schema = |tools: &Tools| {
            tools.list().into_iter().find(|t| t.name == "create_chat").unwrap().input_schema["properties"].clone()
        };
        assert!(schema(&off).get("mode").is_none() && schema(&off).get("wait").is_some());
        assert!(schema(&tools).get("mode").is_some() && schema(&tools).get("wait").is_none());
    }

    #[tokio::test]
    async fn an_agent_works_with_its_own_children_unless_it_says_why_not() {
        let world = Arc::new(World {
            beta_parent: Some("chat-alpha-1".into()),
            extra_chats: vec![json!({
                "id": "chat-other-9", "deviceId": "dev-remote", "title": "Other", "archived": false,
                "spaceId": "space-remote", "createdAt": "2026-09-01T00:00:00Z",
                "config": { "harness": "codex", "model": null, "reasoning": null, "sandbox": "workspace-write" },
            })],
            ..Default::default()
        });
        let parent = parent_tools(&world, "chat-alpha-1");
        for (tool, args) in [
            ("send_message", json!({ "chat": "Other", "text": "hi" })),
            ("interrupt_chat", json!({ "chat": "Other" })),
            ("archive_chat", json!({ "chat": "Other" })),
        ] {
            let refused = parent.call(tool, args.clone()).await.unwrap_err();
            assert!(refused.contains("isn't your child"), "{tool}: {refused}");
            let mut peer = args;
            peer["peer"] = json!(true);
            parent.call(tool, peer).await.unwrap_or_else(|e| panic!("{tool}: {e}"));
        }
        assert!(
            !methods_written(&world).contains(&methods::REGISTER_DELEGATED_TASK.to_owned()),
            "another chat's turn wakes nobody here"
        );
        parent.call("get_chat", json!({ "chat": "Other" })).await.unwrap();
        parent.call("send_message", json!({ "chat": "Beta", "text": "more" })).await.unwrap();
        let child = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                delegation: Delegation::Child,
                ..Default::default()
            },
        );
        let told = child.call("send_message", json!({ "chat": "Alpha", "text": "done: 3" })).await.unwrap_err();
        assert!(told.contains("final reply goes back"), "{told}");
        child
            .call("send_message", json!({ "chat": "Alpha", "text": "stuck", "peer": true }))
            .await
            .unwrap();
        child.call("send_message", json!({ "chat": "Other", "text": "hi" })).await.unwrap_err();
    }

    #[tokio::test]
    async fn a_wait_that_gives_up_goes_on_in_the_background() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let made = tools
            .call("create_chat", json!({ "prompt": "slow", "mode": "wait", "timeout_secs": 1 }))
            .await
            .unwrap();
        assert_eq!(made["turn"]["outcome"], "timedOut");
        assert!(made["note"].as_str().unwrap().contains("woken"));
        let writes = world.writes.lock().unwrap().clone();
        let updated = writes.iter().find(|(m, _)| m == methods::UPDATE_DELEGATED_TASK).unwrap();
        assert_eq!(updated.1["action"], "async");
    }

    #[tokio::test]
    async fn tasks_are_listed_and_cancelled_by_id() {
        let world = Arc::new(World::default());
        let tools = parent_tools(&world, "chat-alpha-1");
        let listed = tools.call("task_status", json!({})).await.unwrap();
        assert_eq!(listed["tasks"][0]["taskId"], "t1");
        assert_eq!(listed["tasks"][0]["unreachable"], true);
        tools.call("task_status", json!({ "task": "nope" })).await.unwrap_err();
        let cancelled = tools.call("cancel_task", json!({ "task": "t1" })).await.unwrap();
        assert_eq!(cancelled["status"], "cancelled");
        tools.call("cancel_task", json!({ "task": "nope" })).await.unwrap_err();
    }

    #[tokio::test]
    async fn wait_on_an_idle_chat_returns_immediately() {
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let waited = tools
            .call(
                "wait_for_turn",
                json!({ "chat": "alpha", "timeout_secs": 5 }),
            )
            .await
            .unwrap();
        assert_eq!(waited["turn"]["outcome"], "completed");
        assert_eq!(waited["turn"]["replies"][0]["text"], "hello back");
    }

    #[tokio::test]
    async fn send_with_wait_keeps_waiting_until_a_turn_lands() {
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let started = std::time::Instant::now();
        let sent = tools
            .call(
                "send_message",
                json!({ "chat": "alpha", "text": "hi", "wait": true, "timeout_secs": 1 }),
            )
            .await
            .unwrap();
        assert_eq!(sent["turn"]["outcome"], "timedOut");
        assert!(started.elapsed() >= Duration::from_millis(900));
    }

    #[tokio::test]
    async fn batches_dispatch_all_chats_before_waiting_and_keep_partial_results() {
        for (name, requests) in [
            (
                "create_chats",
                json!([
                    {"prompt": "first", "wait": true, "timeout_secs": 1},
                    {"harness": "not-a-harness"},
                    {"prompt": "second", "wait": true, "timeout_secs": 1},
                ]),
            ),
            (
                "send_messages",
                json!([
                    {"chat": "alpha", "text": "first", "wait": true, "timeout_secs": 1},
                    {"chat": "missing", "text": "invalid"},
                    {"chat": "beta", "text": "second", "wait": true, "timeout_secs": 1},
                ]),
            ),
        ] {
            let world = Arc::new(World {
                dispatch_barrier: Some(tokio::sync::Barrier::new(2)),
                ..Default::default()
            });
            let tools = tools(world.clone(), Origin::default());
            let reply = tokio::time::timeout(
                Duration::from_secs(3),
                crate::jsonrpc::handle_request(
                    &tools,
                    json!(42),
                    "tools/call",
                    json!({"name": name, "arguments": {"requests": requests}}),
                ),
            )
            .await
            .expect("both dispatches must proceed while other requests are waiting");
            assert_eq!(reply["result"]["isError"], false, "{reply}");
            let results = &reply["result"]["structuredContent"]["results"];
            for i in [0, 2] {
                assert_eq!(results[i]["index"], i);
                assert_eq!(results[i]["isError"], false, "{reply}");
                assert_eq!(results[i]["result"]["turn"]["outcome"], "timedOut");
            }
            assert_eq!(results[1]["index"], 1);
            assert_eq!(results[1]["isError"], true);
            let writes = world.writes.lock().unwrap();
            let dispatched: Vec<_> = writes
                .iter()
                .filter(|(method, _)| method == methods::QUEUE_COMMAND)
                .collect();
            assert_eq!(dispatched.len(), 2);
            assert_ne!(dispatched[0].1["chatId"], dispatched[1].1["chatId"]);
        }
    }

    #[tokio::test]
    async fn invalid_batch_sizes_have_no_side_effects() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        for name in ["create_chats", "send_messages"] {
            for requests in [vec![], vec![json!({"prompt": "hello"}); MAX_BATCH + 1]] {
                assert!(
                    tools
                        .call(name, json!({"requests": requests}))
                        .await
                        .is_err()
                );
            }
        }
        assert!(world.writes.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wait_on_background_is_offered_only_where_the_runtime_wakes_its_agent() {
        let world = Arc::new(World::default());
        let offered = |chat: Option<&str>, waits: bool| {
            let tools = tools(
                world.clone(),
                Origin {
                    chat_id: chat.map(str::to_owned),
                    waits_on_background: waits,
                    ..Default::default()
                },
            );
            (tools.has("wait_on_background"), tools.waits_on_background())
        };
        assert_eq!(offered(Some("chat-alpha-1"), true), (true, true));
        assert_eq!(offered(Some("chat-alpha-1"), false), (false, false));
        assert_eq!(offered(None, true), (false, false));
        let codex = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                ..Default::default()
            },
        );
        let call = crate::jsonrpc::handle_request(
            &codex,
            json!(1),
            "tools/call",
            json!({ "name": "wait_on_background", "arguments": { "task_ids": ["b1"] } }),
        )
        .await;
        assert!(call["error"]["message"].as_str().unwrap().contains("unknown tool"), "{call}");
    }

    fn origin(chat: &str) -> Origin {
        Origin {
            chat_id: Some(chat.into()),
            device_id: None,
            ..Default::default()
        }
    }

    fn tools_from(world: &Arc<World>, chat: &str) -> Tools {
        tools(world.clone(), origin(chat))
    }

    #[tokio::test]
    async fn navigator_create_chat_uses_board_role_before_sandbox_clamp() {
        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
            })],
            ..Default::default()
        });
        tools_from(&world, "chat-nav")
            .call("create_chat", json!({"task_id":"scout-task","sandbox":"danger-full-access"}))
            .await
            .unwrap();
        let writes = world.writes.lock().unwrap();
        let (_, created) = writes.iter().find(|(_, w)| w["op"] == "createChat").unwrap();
        let cfg: ChatConfig = serde_json::from_value(created["config"].clone()).unwrap();
        assert_eq!(cfg.access, AccessMode::FullAccess);
        assert_eq!(cfg.sandbox, SandboxLevel::ReadOnly);
        assert_eq!(created["isolation"], "shared");
    }

    #[tokio::test]
    async fn shared_worker_never_records_navigator_cwd_as_worktree_path_and_isolated_worktree_does() {
        let board = cielon_proto::MissionBoard {
            mission_id: "m-wt".into(),
            tasks: vec![
                cielon_proto::MissionTask {
                    id: "shared-task".into(),
                    title: "Shared edit".into(),
                    isolation: cielon_proto::TaskIsolation::Shared,
                    ..Default::default()
                },
                cielon_proto::MissionTask {
                    id: "isolated-task".into(),
                    title: "Isolated edit".into(),
                    isolation: cielon_proto::TaskIsolation::Worktree,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                "cwd":"/repo/nav-checkout",
                "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
            })],
            mission_board: Mutex::new(Some(board)),
            provision_worktree_reply: Some(("wt-managed-1".into(), "/repo/.worktrees/wt-1".into())),
            ..Default::default()
        });
        let nav_tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );

        // Shared worker inherits Navigator's cwd, MUST NOT stamp it into task.worktree_path!
        nav_tools
            .call(
                "create_chat",
                json!({"task_id":"shared-task","role":"implementer","prompt":"edit"}),
            )
            .await
            .unwrap();
        {
            let b = world.mission_board.lock().unwrap();
            let t = b.as_ref().unwrap().task("shared-task").unwrap();
            assert_eq!(t.worktree_path, None);
            assert_eq!(t.worktree_id, None);
            assert_eq!(t.isolation, cielon_proto::TaskIsolation::Shared);
        }

        // Worktree worker with distinct managed worktree DOES record worktree_path & worktree_id.
        nav_tools
            .call(
                "create_chat",
                json!({"task_id":"isolated-task","role":"implementer","prompt":"edit"}),
            )
            .await
            .unwrap();
        {
            let b = world.mission_board.lock().unwrap();
            let t = b.as_ref().unwrap().task("isolated-task").unwrap();
            assert_eq!(t.worktree_path.as_deref(), Some("/repo/.worktrees/wt-1"));
            assert_eq!(t.worktree_id.as_deref(), Some("wt-managed-1"));
            assert_eq!(t.isolation, cielon_proto::TaskIsolation::Worktree);
        }
    }

    #[tokio::test]
    async fn reuse_worktree_of_with_task_id_does_not_inherit_worktree_isolation() {
        let base = std::env::temp_dir().join(format!(
            "cielon-tools-reuse-{}",
            uuid::Uuid::new_v4()
        ));
        let nav_dir = base.join("main");
        let wt_dir = base.join("wt-t1");
        std::fs::create_dir_all(&nav_dir).unwrap();
        std::fs::create_dir_all(&wt_dir).unwrap();
        let nav_str = nav_dir.to_str().unwrap().to_owned();
        let wt_str = wt_dir.to_str().unwrap().to_owned();

        let board = cielon_proto::MissionBoard {
            mission_id: "m-reuse".into(),
            tasks: vec![
                cielon_proto::MissionTask {
                    id: "t1".into(),
                    title: "Implement feature".into(),
                    isolation: cielon_proto::TaskIsolation::Worktree,
                    worktree_id: Some("wt-1".into()),
                    worktree_path: Some(wt_str.clone()),
                    branch: Some("cielon/t1".into()),
                    harness: Some(HarnessId::Codex),
                    ..Default::default()
                },
                cielon_proto::MissionTask {
                    id: "t-stale".into(),
                    title: "Stale parent checkout".into(),
                    isolation: cielon_proto::TaskIsolation::Worktree,
                    worktree_id: Some("wt-stale".into()),
                    worktree_path: Some(nav_str.clone()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                "cwd": nav_str,
                "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
            })],
            mission_board: Mutex::new(Some(board)),
            ..Default::default()
        });
        let nav_tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );

        // Stale task whose worktree_path points to Navigator's own cwd MUST fail upfront
        // BEFORE any child chat is created!
        let err = nav_tools
            .call(
                "create_chat",
                json!({
                    "task_id": "t-stale",
                    "reuse_worktree_of": "t-stale",
                    "role": "reviewer",
                    "harness": "claude-code"
                }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("same checkout"), "{err}");
        assert!(
            world
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["op"] != "createChat"),
            "no child chat may be created when reuse_worktree_of points to Navigator cwd"
        );

        // Reviewer inspecting t1 via task_id + reuse_worktree_of MUST reuse wt_str
        // with isolation="shared", NOT inherit isolation="worktree".
        nav_tools
            .call(
                "create_chat",
                json!({
                    "task_id": "t1",
                    "reuse_worktree_of": "t1",
                    "role": "reviewer",
                    "harness": "claude-code"
                }),
            )
            .await
            .unwrap();
        {
            let writes = world.writes.lock().unwrap();
            let (_, created) = writes.iter().find(|(_, w)| w["op"] == "createChat").unwrap();
            assert_eq!(created["isolation"], "shared");
            assert_eq!(created["cwd"], wt_str);
            assert_eq!(created["branch"], "cielon/t1");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn navigator_remote_target_skips_local_connectivity_and_enforces_destination_connectivity() {
        // Local LIST_CREW only reports `claude-code` as connected (NOT `codex`), while
        // remote device `Worker` (`dev-remote`) has `codex` installed and enabled.
        // 1. When `codex` is signed out on `Worker`, Navigator dispatch MUST reject clearly
        //    before creating a chat.
        let world_signed_out = Arc::new(World {
            extra_chats: vec![json!({
                "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
            })],
            remote_accounts: Some(json!({"accounts": [], "warnings": []})),
            ..Default::default()
        });
        let nav_out = tools(
            world_signed_out.clone(),
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        let err = nav_out
            .call(
                "create_chat",
                json!({"harness":"codex","device":"Worker","role":"implementer"}),
            )
            .await
            .unwrap_err();
        assert!(
            err.contains("not connected (signed out)") && err.contains("dev-remote"),
            "{err}"
        );
        assert!(
            world_signed_out
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["op"] != "createChat"),
            "signed-out remote harness must be rejected before creating chat"
        );

        // 2. When `codex` IS actively signed in on `Worker`, Navigator dispatch skips the
        //    local crew connectivity check and succeeds on `dev-remote`.
        let world_signed_in = Arc::new(World {
            extra_chats: vec![json!({
                "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
            })],
            remote_accounts: Some(json!({"accounts": [{
                "id": "remote-codex", "harness": "codex", "active": true,
                "email": null, "planLabel": null
            }], "warnings": []})),
            cloud_device: true,
            cloud_harnesses: Some(json!([
                {"id": "claude-code", "name": "Claude Code", "installed": true, "enabled": true},
                {"id": "codex", "name": "Codex", "installed": true, "enabled": true}
            ])),
            cloud_accounts: Some(json!({"accounts": [{
                "id": "cloud-codex", "harness": "codex", "active": true,
                "email": null, "planLabel": null
            }], "warnings": []})),
            ..Default::default()
        });
        let nav_in = tools(
            world_signed_in.clone(),
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        let created = nav_in
            .call(
                "create_chat",
                json!({"harness":"codex","device":"Worker","role":"implementer"}),
            )
            .await
            .unwrap();
        assert_eq!(created["deviceId"], "dev-remote");
        assert_eq!(created["harness"], "codex");

        // 3. Cloud dispatch with `codex` also skips originating-host connectivity check.
        let cloud_created = nav_in
            .call(
                "create_chat",
                json!({"harness":"codex","cloud":true,"role":"implementer"}),
            )
            .await
            .unwrap();
        assert_eq!(cloud_created["harness"], "codex");
    }

    #[tokio::test]
    async fn navigator_project_remote_and_cloud_connectivity_verification() {
        let nav_chat = json!({
            "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
            "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
            "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
        });

        // 1. Project-only remote target (`space-unique` -> `dev-remote`) with EXPLICIT harness
        //    and AUTOMATIC harness skips originating-host checks and enforces destination checks.
        let world_remote_signed_in = Arc::new(World {
            extra_chats: vec![nav_chat.clone()],
            remote_accounts: Some(json!({"accounts": [{
                "id": "remote-codex", "harness": "codex", "active": true,
                "email": null, "planLabel": null
            }], "warnings": []})),
            ..Default::default()
        });
        let nav_remote_in = tools(
            world_remote_signed_in,
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        // Explicit `codex` via project-only (no `device` arg): codex is uninstalled locally,
        // connected on `dev-remote` -> succeeds!
        let explicit_proj = nav_remote_in
            .call(
                "create_chat",
                json!({"project":"space-unique","harness":"codex","role":"implementer"}),
            )
            .await
            .unwrap();
        assert_eq!(explicit_proj["deviceId"], "dev-remote");
        assert_eq!(explicit_proj["harness"], "codex");

        // Automatic harness selection via project-only (no `device`, no `harness`):
        // picks `codex` (connected on `dev-remote`) instead of local `claude-code`!
        let auto_proj = nav_remote_in
            .call(
                "create_chat",
                json!({"project":"space-unique","role":"implementer"}),
            )
            .await
            .unwrap();
        assert_eq!(auto_proj["deviceId"], "dev-remote");
        assert_eq!(auto_proj["harness"], "codex");

        // Project-only remote target when `codex` is signed out on `dev-remote` fails for BOTH!
        let world_remote_signed_out = Arc::new(World {
            extra_chats: vec![nav_chat.clone()],
            remote_accounts: Some(json!({"accounts": [], "warnings": []})),
            ..Default::default()
        });
        let nav_remote_out = tools(
            world_remote_signed_out,
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        let err_explicit = nav_remote_out
            .call(
                "create_chat",
                json!({"project":"space-unique","harness":"codex","role":"implementer"}),
            )
            .await
            .unwrap_err();
        assert!(err_explicit.contains("not connected"), "{err_explicit}");
        let err_auto = nav_remote_out
            .call(
                "create_chat",
                json!({"project":"space-unique","role":"implementer"}),
            )
            .await
            .unwrap_err();
        assert!(err_auto.contains("No connected harness"), "{err_auto}");

        // 2. Cloud host connectivity check via Cloud `list_harnesses` + `list_agent_accounts`.
        let world_cloud_disconnected = Arc::new(World {
            extra_chats: vec![nav_chat.clone()],
            cloud_device: true,
            cloud_harnesses: Some(json!([
                {"id": "claude-code", "name": "Claude Code", "installed": true, "enabled": false},
                {"id": "codex", "name": "Codex", "installed": true, "enabled": true}
            ])),
            cloud_accounts: Some(json!({"accounts": [], "warnings": []})),
            ..Default::default()
        });
        let nav_cloud_out = tools(
            world_cloud_disconnected,
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        let cloud_err = nav_cloud_out
            .call(
                "create_chat",
                json!({"cloud": true, "harness": "codex", "role": "implementer"}),
            )
            .await
            .unwrap_err();
        assert!(
            cloud_err.contains("not connected") && cloud_err.contains("cloud-acct"),
            "{cloud_err}"
        );
        let cloud_disabled_err = nav_cloud_out
            .call(
                "create_chat",
                json!({"cloud": true, "harness": "claude-code", "role": "implementer"}),
            )
            .await
            .unwrap_err();
        assert!(
            cloud_disabled_err.contains("not connected")
                && cloud_disabled_err.contains("cloud-acct"),
            "{cloud_disabled_err}"
        );
        let cloud_auto_err = nav_cloud_out
            .call("create_chat", json!({"cloud": true, "role": "implementer"}))
            .await
            .unwrap_err();
        assert!(
            cloud_auto_err.contains("No connected harness"),
            "{cloud_auto_err}"
        );

        // When Cloud reports `codex` connected (active account) and `claude-code` disabled,
        // both explicit `codex` AND automatic Cloud dispatch select connected `codex`!
        let world_cloud_connected = Arc::new(World {
            extra_chats: vec![nav_chat],
            cloud_device: true,
            cloud_harnesses: Some(json!([
                {"id": "claude-code", "name": "Claude Code", "installed": true, "enabled": false},
                {"id": "codex", "name": "Codex", "installed": true, "enabled": true}
            ])),
            cloud_accounts: Some(json!({"accounts": [{
                "id": "cloud-codex", "harness": "codex", "active": true,
                "email": null, "planLabel": null
            }], "warnings": []})),
            ..Default::default()
        });
        let nav_cloud_in = tools(
            world_cloud_connected,
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        let cloud_ok = nav_cloud_in
            .call(
                "create_chat",
                json!({"cloud": true, "harness": "codex", "role": "implementer"}),
            )
            .await
            .unwrap();
        assert_eq!(cloud_ok["harness"], "codex");
        let cloud_auto_ok = nav_cloud_in
            .call("create_chat", json!({"cloud": true, "role": "implementer"}))
            .await
            .unwrap();
        assert_eq!(cloud_auto_ok["harness"], "codex");
    }

    #[tokio::test]
    async fn navigator_cloud_dispatch_fails_closed_on_discovery_error_or_missing_cloud_host() {
        let nav_chat = json!({
            "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
            "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
            "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
        });
        let nav_origin = || Origin {
            chat_id: Some("chat-nav".into()),
            delegation: Delegation::Parent,
            ..Default::default()
        };

        // 1. Propagate list_devices (WATCH_DEVICES) failure instead of swallowing it.
        let world_devices_err = Arc::new(World {
            extra_chats: vec![nav_chat.clone()],
            devices_error: true,
            ..Default::default()
        });
        let nav_dev_err = tools(world_devices_err.clone(), nav_origin());
        let err_explicit = nav_dev_err
            .call(
                "create_chat",
                json!({"cloud": true, "harness": "codex", "role": "implementer"}),
            )
            .await
            .unwrap_err();
        assert!(
            err_explicit.contains("list_devices")
                || err_explicit.contains("device registry unavailable"),
            "{err_explicit}"
        );
        let err_auto = nav_dev_err
            .call("create_chat", json!({"cloud": true, "role": "implementer"}))
            .await
            .unwrap_err();
        assert!(
            err_auto.contains("list_devices") || err_auto.contains("device registry unavailable"),
            "{err_auto}"
        );
        assert!(
            world_devices_err
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["op"] != "createChat"),
            "devices discovery error must prevent createChat"
        );

        // 2. Fail closed when no Cloud host device is discovered (cloud_host == None).
        let world_no_cloud = Arc::new(World {
            extra_chats: vec![nav_chat.clone()],
            cloud_device: false,
            ..Default::default()
        });
        let nav_no_cloud = tools(world_no_cloud.clone(), nav_origin());
        for args in [
            json!({"cloud": true, "harness": "codex", "role": "implementer"}),
            json!({"isolation": "cloud", "harness": "claude-code", "role": "implementer"}),
            json!({"cloud": true, "role": "implementer"}),
            json!({"isolation": "cloud", "role": "implementer"}),
        ] {
            let err = nav_no_cloud.call("create_chat", args.clone()).await.unwrap_err();
            assert!(
                err.contains("No Cloud host device found"),
                "args={args} must fail closed when cloud_host is None: {err}"
            );
        }
        assert!(
            world_no_cloud
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["op"] != "createChat"),
            "missing Cloud host must prevent createChat"
        );

        // 3. Fail closed when Cloud host reports empty harness catalog or catalog lookup error.
        let world_empty_cloud_harnesses = Arc::new(World {
            extra_chats: vec![nav_chat.clone()],
            cloud_device: true,
            cloud_harnesses: Some(json!([])),
            cloud_accounts: Some(json!({"accounts": [], "warnings": []})),
            ..Default::default()
        });
        let nav_empty = tools(world_empty_cloud_harnesses.clone(), nav_origin());
        let err_empty_explicit = nav_empty
            .call(
                "create_chat",
                json!({"cloud": true, "harness": "codex", "role": "implementer"}),
            )
            .await
            .unwrap_err();
        assert!(
            err_empty_explicit.contains("not available") && err_empty_explicit.contains("cloud-acct"),
            "{err_empty_explicit}"
        );
        let err_empty_auto = nav_empty
            .call("create_chat", json!({"cloud": true, "role": "implementer"}))
            .await
            .unwrap_err();
        assert!(
            err_empty_auto.contains("No connected harness") && err_empty_auto.contains("cloud-acct"),
            "{err_empty_auto}"
        );
        assert!(
            world_empty_cloud_harnesses
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["op"] != "createChat"),
            "empty Cloud harness catalog must prevent createChat"
        );

        let world_cloud_catalog_err = Arc::new(World {
            extra_chats: vec![nav_chat],
            cloud_device: true,
            catalog_error: Some(methods::LIST_HARNESSES),
            ..Default::default()
        });
        let nav_cat_err = tools(world_cloud_catalog_err.clone(), nav_origin());
        for args in [
            json!({"cloud": true, "harness": "codex", "role": "implementer"}),
            json!({"cloud": true, "role": "implementer"}),
        ] {
            let err = nav_cat_err.call("create_chat", args.clone()).await.unwrap_err();
            assert!(
                err.contains("catalog unavailable") || err.contains("cloud-acct"),
                "args={args} must fail closed on Cloud harnesses_on error: {err}"
            );
        }
        assert!(
            world_cloud_catalog_err
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["op"] != "createChat"),
            "Cloud harnesses_on error must prevent createChat"
        );
    }

    #[tokio::test]
    async fn mission_update_retries_on_optimistic_concurrency_conflict_without_clobbering() {
        let t0 = chrono::Utc::now();
        let initial = cielon_proto::MissionBoard {
            mission_id: "m-cas".into(),
            updated_at: t0,
            tasks: vec![
                cielon_proto::MissionTask {
                    id: "t1".into(),
                    title: "Task 1".into(),
                    ..Default::default()
                },
                cielon_proto::MissionTask {
                    id: "t2".into(),
                    title: "Task 2".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut concurrent = initial.clone();
        concurrent.updated_at = t0 + chrono::Duration::seconds(1);
        concurrent.task_mut("t2").unwrap().status = cielon_proto::MissionTaskStatus::Landed;
        concurrent.task_mut("t2").unwrap().landed_commit = Some("deadbeef".into());

        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
            })],
            mission_board: Mutex::new(Some(initial)),
            upsert_conflict_once: Mutex::new(Some(concurrent)),
            ..Default::default()
        });
        tools_from(&world, "chat-nav")
            .call(
                "mission_update",
                json!({"task_id": "t1", "summary": "Updated cleanly"}),
            )
            .await
            .unwrap();

        let final_board = world.mission_board.lock().unwrap().clone().unwrap();
        // Concurrent engine landing of t2 was preserved AND t1's update succeeded on retry!
        assert_eq!(
            final_board.task("t1").unwrap().summary.as_deref(),
            Some("Updated cleanly")
        );
        assert_eq!(
            final_board.task("t2").unwrap().status,
            cielon_proto::MissionTaskStatus::Landed
        );
        assert_eq!(
            final_board.task("t2").unwrap().landed_commit.as_deref(),
            Some("deadbeef")
        );
    }

    #[tokio::test]
    async fn send_message_downgrades_unsteerable_steer_and_accounts_attempt() {
        let board = cielon_proto::MissionBoard {
            mission_id: "m-steer".into(),
            tasks: vec![cielon_proto::MissionTask {
                id: "t1".into(),
                title: "Work".into(),
                worker_chat_id: Some("chat-worker".into()),
                attempts: 1,
                max_attempts: 3,
                ..Default::default()
            }],
            ..Default::default()
        };
        let world = Arc::new(World {
            extra_chats: vec![
                json!({
                    "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                    "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                    "config":{"harness":"claude-code","sandbox":"read-only","access":"full-access"}
                }),
                json!({
                    "id":"chat-worker","parentChatId":"chat-nav","childKind":"subagent","deviceId":"dev-local",
                    "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                    "config":{"harness":"claude-code","sandbox":"workspace-write","access":"full-access"}
                }),
            ],
            sessions: vec![json!({
                "chatId": "chat-worker",
                "deviceId": "dev-local",
                "status": "working",
                "updatedAt": "2026-09-01T00:00:00Z"
            })],
            mission_board: Mutex::new(Some(board)),
            // Simulate engine reporting the live turn is NOT steerable mid-turn.
            steered_active_turn: Some(false),
            ..Default::default()
        });
        let nav_tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        let reply = nav_tools
            .call(
                "send_message",
                json!({"chat": "chat-worker", "text": "follow up", "mode": "steer"}),
            )
            .await
            .unwrap();
        // Delivery was downgraded to queue (NOT retry-exempt steer) AND attempt was incremented!
        assert_eq!(reply["sent"]["delivery"], "queue");
        let b = world.mission_board.lock().unwrap();
        assert_eq!(b.as_ref().unwrap().task("t1").unwrap().attempts, 2);
    }

    #[tokio::test]
    async fn navigator_custom_role_and_retry_guardrail_rollback() {
        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                "config":{"harness":"claude-code","sandbox":"read-only","access":"supervised"}
            })],
            retry_limit: Some(1),
            ..Default::default()
        });
        let t = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-nav".into()),
                delegation: Delegation::Parent,
                ..Default::default()
            },
        );
        t.call(
            "mission_plan",
            json!({
                "goal": "Polish UI",
                "tasks": [{
                    "id": "ui-1",
                    "title": "Sidebar polish",
                    "role": "ui-and-visual-specialist"
                }]
            }),
        )
        .await
        .unwrap();

        {
            let board = world.mission_board.lock().unwrap().clone().unwrap();
            let task = board.task("ui-1").unwrap();
            assert_eq!(task.role, cielon_proto::MissionRole::Custom);
            assert_eq!(task.role_name.as_deref(), Some("ui-and-visual-specialist"));
            assert_eq!(task.effective_role_name(), "ui-and-visual-specialist");
            assert_eq!(task.max_attempts, 0);
        }

        // Attempt #1 of a 1-attempt task MUST succeed (no off-by-one!) and inherit custom role access/isolation.
        let first = t
            .call(
                "create_chat",
                json!({
                    "task_id": "ui-1",
                    "sandbox": "danger-full-access",
                    "prompt": "Polish the sidebar"
                }),
            )
            .await
            .unwrap();
        let first_chat_id = first["chatId"].as_str().unwrap().to_string();
        {
            let writes = world.writes.lock().unwrap();
            let (_, created) = writes.iter().find(|(_, w)| w["op"] == "createChat").unwrap();
            let cfg: ChatConfig = serde_json::from_value(created["config"].clone()).unwrap();
            assert_eq!(cfg.access, AccessMode::FullAccess);
            assert_eq!(cfg.sandbox, SandboxLevel::DangerFullAccess);
            assert_eq!(created["isolation"], "worktree");
        }
        {
            let board = world.mission_board.lock().unwrap().clone().unwrap();
            let task = board.task("ui-1").unwrap();
            assert_eq!(task.attempts, 1);
            assert_eq!(task.status, cielon_proto::MissionTaskStatus::Running);
            assert_eq!(task.worker_chat_id.as_deref(), Some(first_chat_id.as_str()));
        }

        // Simulate attempt #1 finishing into FixRequested, then attempting #2 (which exceeds limit=1).
        {
            let mut guard = world.mission_board.lock().unwrap();
            guard.as_mut().unwrap().task_mut("ui-1").unwrap().status =
                cielon_proto::MissionTaskStatus::FixRequested;
        }
        let err = t
            .call(
                "create_chat",
                json!({
                    "task_id": "ui-1",
                    "prompt": "Try again"
                }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("RetryLimit"), "{err}");

        // Board stays PausedGuardrail, task rolled back to FixRequested / attempts=1 / original worker,
        // and the orphaned rejected chat was archived!
        let board = world.mission_board.lock().unwrap().clone().unwrap();
        assert_eq!(board.status, cielon_proto::MissionStatus::PausedGuardrail);
        assert!(matches!(
            board.pause_reason,
            Some(cielon_proto::MissionPauseReason::RetryLimit { attempts: 1, .. })
        ));
        let task = board.task("ui-1").unwrap();
        assert_eq!(task.status, cielon_proto::MissionTaskStatus::FixRequested);
        assert_eq!(task.attempts, 1);
        assert_eq!(task.worker_chat_id.as_deref(), Some(first_chat_id.as_str()));

        let writes = world.writes.lock().unwrap();
        let archived_orphan = writes.iter().any(|(_, w)| {
            w["op"] == "setChatArchived"
                && w["archived"] == true
                && w["chatId"].as_str() != Some(first_chat_id.as_str())
        });
        assert!(archived_orphan, "rejected orphan chat must be archived");
    }

    #[tokio::test]
    async fn navigator_create_chat_matches_live_access_and_clamps_read_only_roles() {
        for live in ["full-access", "supervised"] {
            let world = Arc::new(World {
                extra_chats: vec![json!({
                    "id":"chat-nav","kind":"navigator","deviceId":"dev-local",
                    "archived":false,"spaceId":"space-1","createdAt":"2026-09-01T00:00:00Z",
                    "config":{"harness":"claude-code","sandbox":"read-only","access":live}
                })],
                ..Default::default()
            });
            let tools = tools_from(&world, "chat-nav");
            for (role, expected_access, expected_sandbox) in [
                ("implementer", live, if live == "full-access" { "danger-full-access" } else { "workspace-write" }),
                ("tester", "full-access", "danger-full-access"),
                ("scout", live, "read-only"),
                ("reviewer", "full-access", "read-only"),
            ] {
                tools.call("create_chat", json!({"role":role,"sandbox":"danger-full-access"})).await.unwrap();
                let writes = world.writes.lock().unwrap();
                let (_, created) = writes.iter().rev().find(|(_, w)| w["op"] == "createChat").unwrap();
                let cfg: ChatConfig = serde_json::from_value(created["config"].clone()).unwrap();
                assert_eq!(json!(cfg.access), expected_access, "{role} from {live}");
                assert_eq!(json!(cfg.sandbox), expected_sandbox, "{role} from {live}");
            }
        }
    }

    #[tokio::test]
    async fn a_chat_creates_chats_with_no_more_access_than_its_own() {
        let supervised = json!({
            "id": "chat-careful", "deviceId": "dev-local", "title": "Careful",
            "archived": false, "spaceId": "space-1",
            "config": { "harness": "claude-code", "sandbox": "workspace-write", "access": "supervised" },
            "createdAt": "2026-09-01T00:00:00Z"
        });
        let world = Arc::new(World {
            extra_chats: vec![supervised],
            ..Default::default()
        });
        let tools = tools_from(&world, "chat-careful");
        tools.call("create_chat", json!({})).await.unwrap();
        tools
            .call("create_chat", json!({"access": "supervised", "plan": true}))
            .await
            .unwrap();
        let capped = tools
            .call("create_chat", json!({"access": "full-access", "sandbox": "danger-full-access"}))
            .await
            .unwrap();
        assert!(capped["accessCapped"].as_str().unwrap().contains("no more"), "{capped}");
        let writes = world.writes.lock().unwrap();
        let created: Vec<&Value> = writes
            .iter()
            .filter(|(_, w)| w["op"] == "createChat")
            .map(|(_, w)| w)
            .collect();
        assert_eq!(created.len(), 3);
        assert_eq!(created[0]["config"]["access"], "supervised", "inherited");
        assert_eq!(created[1]["config"]["plan"], true);
        assert_eq!(created[2]["config"]["access"], "supervised", "capped");
        assert_eq!(created[2]["config"]["sandbox"], "workspace-write", "capped");
        drop(writes);
        tools_from(&world, "chat-alpha-1")
            .call("create_chat", json!({}))
            .await
            .unwrap();
        let writes = world.writes.lock().unwrap();
        let last = writes
            .iter()
            .rev()
            .find(|(_, w)| w["op"] == "createChat")
            .unwrap();
        assert!(last.1["config"].get("access").is_none());
    }

    #[tokio::test]
    async fn a_chat_created_without_a_model_runs_its_creators() {
        let world = Arc::new(World::default());
        let alpha = tools_from(&world, "chat-alpha-1");
        let created = alpha.call("create_chat", json!({})).await.unwrap();
        assert_eq!(created["model"], "opus", "inherited");
        let picked = alpha
            .call("create_chat", json!({"model": "sonnet"}))
            .await
            .unwrap();
        assert_eq!(picked["model"], "sonnet", "an explicit pick wins");
        let off_catalog = json!({
            "id": "chat-custom", "deviceId": "dev-local", "title": "Custom",
            "archived": false, "spaceId": "space-1",
            "config": { "harness": "claude-code", "model": "gateway/x", "sandbox": "workspace-write" },
            "createdAt": "2026-09-01T00:00:00Z"
        });
        let world = Arc::new(World {
            extra_chats: vec![off_catalog],
            ..Default::default()
        });
        let created = tools_from(&world, "chat-custom")
            .call("create_chat", json!({}))
            .await
            .unwrap();
        assert!(created["model"].is_null(), "{created}");
        let writes = world.writes.lock().unwrap();
        assert!(writes[0].1["config"]["model"].is_null());
    }

    #[tokio::test]
    async fn delegation_is_one_level_deep() {
        let world = Arc::new(World {
            beta_parent: Some("chat-alpha-1".into()),
            deep: true,
            ..Default::default()
        });
        let created = tools(world.clone(), origin("chat-alpha-1"))
            .call("create_chat", json!({}))
            .await
            .unwrap();
        assert_eq!(created["parentChatId"], "chat-alpha-1");
        for (from, args) in [
            ("chat-beta-2", json!({})),
            ("chat-beta-2", json!({"kind":"chat"})),
            ("chat-beta-2", json!({"parent":"Alpha"})),
            ("chat-delta-4", json!({})),
        ] {
            let refused = tools(world.clone(), origin(from))
                .call("create_chat", args)
                .await
                .unwrap_err();
            assert!(
                refused.contains("can't create chats of its own"),
                "{refused}"
            );
        }

        let root = tools(world.clone(), Origin::default());
        assert!(
            root.call("create_chat", json!({"parent":"Beta"}))
                .await
                .unwrap_err()
                .contains("itself a delegated chat")
        );
        let batch = root
            .call(
                "create_chats",
                json!({"requests":[{"parent":"Beta"}, {"parent":"Alpha"}]}),
            )
            .await
            .unwrap();
        let results = batch["results"].as_array().unwrap();
        assert_eq!(results[0]["isError"], true);
        assert_ne!(results[1]["isError"], true);
        assert!(
            world
                .writes
                .lock()
                .unwrap()
                .iter()
                .all(|(_, w)| w["parentChatId"] != "chat-beta-2")
        );
    }

    #[tokio::test]
    async fn a_cloud_child_runs_on_its_own_machine_with_clouds_agents() {
        let world = Arc::new(World::default());
        let alpha = tools(world.clone(), origin("chat-alpha-1"));
        let created = alpha
            .call("create_chat", json!({"cloud": true}))
            .await
            .unwrap();
        assert_eq!(created["deviceId"], "cloud-child");
        assert_eq!(
            created["harness"], "claude-code",
            "Cloud's first agent by default"
        );
        let sent = world
            .writes
            .lock()
            .unwrap()
            .iter()
            .find(|(method, w)| method == methods::MUTATE && w["op"] == "createChat")
            .map(|(_, w)| w.clone())
            .unwrap();
        assert_eq!(sent["cloud"], true);
        assert_eq!(sent["parentChatId"], "chat-alpha-1");
        let refused = alpha
            .call("create_chat", json!({"cloud": true, "harness": "acp.gemini"}))
            .await
            .unwrap_err();
        assert!(refused.contains("built-in agents only"), "{refused}");
    }

    #[tokio::test]
    async fn connected_means_installed_enabled_and_not_known_signed_out() {
        let accounts = |active: bool| {
            json!({ "accounts": [{
                "id": "a1", "harness": "claude-code", "active": active,
                "email": null, "planLabel": null
            }], "warnings": [] })
        };
        let unknown = tools(Arc::new(World::default()), Origin::default());
        let listed = unknown.call("list_harnesses", json!({})).await.unwrap();
        let claude = &listed["harnesses"][0];
        assert_eq!(claude["signedIn"], Value::Null);
        assert_eq!(claude["connected"], true);
        assert_eq!(listed["harnesses"][1]["connected"], false);

        let signed_out = Arc::new(World {
            accounts: Some(accounts(false)),
            ..Default::default()
        });
        let tools_out = tools(signed_out.clone(), Origin::default());
        let listed = tools_out.call("list_harnesses", json!({})).await.unwrap();
        assert_eq!(listed["harnesses"][0]["signedIn"], false);
        assert_eq!(listed["harnesses"][0]["connected"], false);
        assert_eq!(listed["harnesses"][0]["available"], true);
        let created = tools_out
            .call("create_chat", json!({"harness": "claude-code"}))
            .await
            .unwrap();
        assert!(
            created["warning"]
                .as_str()
                .unwrap()
                .contains("not look signed in"),
            "{created}"
        );

        let signed_in = Arc::new(World {
            accounts: Some(accounts(true)),
            ..Default::default()
        });
        let tools_in = tools(signed_in, Origin::default());
        let listed = tools_in.call("list_harnesses", json!({})).await.unwrap();
        assert_eq!(listed["harnesses"][0]["signedIn"], true);
        assert_eq!(listed["harnesses"][0]["connected"], true);
        let created = tools_in.call("create_chat", json!({})).await.unwrap();
        assert!(created.get("warning").is_none());
    }

    #[tokio::test]
    async fn remote_login_state_and_nested_kinds_use_the_selected_host() {
        let world = Arc::new(World {
            beta_parent: Some("chat-alpha-1".into()),
            deep: true,
            accounts: Some(json!({"accounts": [], "warnings": []})),
            remote_accounts: Some(json!({"accounts": [{
                "id": "remote-account", "harness": "codex", "active": true,
                "email": null, "planLabel": null
            }], "warnings": []})),
            ..Default::default()
        });
        let top = tools(world.clone(), origin("chat-alpha-1"));
        let listed = top
            .call("list_harnesses", json!({"device":"Worker"}))
            .await
            .unwrap();
        assert_eq!(listed["harnesses"][0]["signedIn"], true);
        assert_eq!(listed["harnesses"][0]["connected"], true);
        assert_eq!(listed["harnesses"][1]["connected"], false);
        let created = top
            .call("create_chat", json!({"kind":"side", "device":"Worker"}))
            .await
            .unwrap();
        assert_eq!(created["kind"], "side");
        assert_eq!(created["parentChatId"], "chat-alpha-1");
        assert_eq!(created["deviceId"], "dev-remote");
        assert_eq!(created["harness"], "codex");
        assert!(created.get("warning").is_none(), "{created}");
        for from in ["chat-beta-2", "chat-delta-4"] {
            let batch = tools(world.clone(), origin(from))
                .call(
                    "create_chats",
                    json!({"requests":[
                        {"kind":"side", "device":"Worker"},
                        {"kind":"chat", "device":"Worker"},
                        {"parent":"Alpha", "device":"Worker"}
                    ]}),
                )
                .await
                .unwrap();
            for result in batch["results"].as_array().unwrap() {
                assert_eq!(result["isError"], true);
                assert!(
                    result["error"]
                        .as_str()
                        .unwrap()
                        .contains("can't create chats of its own"),
                    "{result}"
                );
            }
        }
        let reads = world.reads.lock().unwrap();
        assert!(
            reads
                .iter()
                .any(|(method, params)| method == methods::LIST_AGENT_ACCOUNTS
                    && params["targetDeviceId"] == "dev-remote")
        );
        assert!(
            reads
                .iter()
                .all(|(_, params)| params["targetDeviceId"] == "dev-remote")
        );
    }

    #[tokio::test]
    async fn kinds_default_children_to_subagents_and_reject_invalid_arguments_before_writing() {
        let world = Arc::new(World::default());
        let root = tools(world.clone(), Origin::default());
        for args in [
            json!({"kind":"side"}),
            json!({"kind":"subagent"}),
            json!({"kind":"unknown"}),
            json!({"kind":"chat", "parent":"Alpha", "title":"must not write"}),
        ] {
            assert!(root.call("create_chat", args).await.is_err());
        }
        assert!(world.writes.lock().unwrap().is_empty());
        let from_chat = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: None,
                ..Default::default()
            },
        );
        for (args, kind, parent) in [
            (json!({"kind":"chat"}), "chat", Value::Null),
            (json!({"kind":"chat", "parent":"  "}), "chat", Value::Null),
            (json!({"kind":"side"}), "side", json!("chat-alpha-1")),
            (json!({"kind":"subagent"}), "subagent", json!("chat-alpha-1")),
            (json!({}), "subagent", json!("chat-alpha-1")),
            (json!({"parent":"Beta"}), "subagent", json!("chat-beta-2")),
            (json!({"kind":"side", "parent":"Beta"}), "side", json!("chat-beta-2")),
        ] {
            let created = from_chat.call("create_chat", args).await.unwrap();
            assert_eq!(created["kind"], kind);
            assert_eq!(created["parentChatId"], parent);
            let writes = world.writes.lock().unwrap();
            let row = &writes.last().unwrap().1;
            if kind == "chat" {
                assert!(row.get("parentChatId").is_none());
                assert!(row.get("childKind").is_none());
            } else {
                assert_eq!(row["parentChatId"], parent);
                assert_eq!(row["childKind"], kind);
            }
        }
        assert_eq!(
            root.call("create_chat", json!({})).await.unwrap()["kind"],
            "chat"
        );
        assert_eq!(
            root.call("create_chat", json!({"kind":"side", "parent":"Alpha"}))
                .await
                .unwrap()["kind"],
            "side"
        );
        assert_eq!(
            root.call("create_chat", json!({"parent":"Alpha"})).await.unwrap()["kind"],
            "subagent"
        );
    }

    #[tokio::test]
    async fn project_and_device_resolution_scopes_names_and_exact_paths() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        for args in [
            json!({"project":"comet"}),
            json!({"project":"/repo/comet"}),
            json!({"project":"space-1", "device":"Worker"}),
            json!({"project":"missing", "device":"Worker"}),
            json!({"device":"missing"}),
        ] {
            let error = tools.call("create_chat", args).await.unwrap_err();
            assert!(world.writes.lock().unwrap().is_empty(), "{error}");
        }
        let error = tools
            .call("create_chat", json!({"project":"/repo/comet"}))
            .await
            .unwrap_err();
        for candidate in ["space-1", "space-remote", "dev-local", "dev-remote"] {
            assert!(error.contains(candidate), "{error}");
        }
        for project in ["comet", "/repo/comet", "space-remote"] {
            let created = tools
                .call("create_chat", json!({"project":project,"device":"Worker"}))
                .await
                .unwrap();
            assert_eq!(created["deviceId"], "dev-remote");
            assert_eq!(created["project"]["id"], "space-remote");
            assert_eq!(created["harness"], "codex");
        }
        let created = tools
            .call("create_chat", json!({"project":"unique"}))
            .await
            .unwrap();
        assert_eq!(created["deviceId"], "dev-remote");
        let created = tools
            .call("create_chat", json!({"device":"dev-remote"}))
            .await
            .unwrap();
        assert!(created["project"].is_null());
        assert_eq!(created["deviceId"], "dev-remote");
        let created = tools.call("create_chat", json!({})).await.unwrap();
        assert_eq!(created["deviceId"], "dev-local");
    }

    #[tokio::test]
    async fn discovery_and_creation_use_the_selected_hosts_catalogs() {
        let world = Arc::new(World::default());
        let tools = tools(world.clone(), Origin::default());
        assert_eq!(
            tools.call("list_projects", json!({})).await.unwrap()["projects"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let projects = tools
            .call("list_projects", json!({"device":"Worker"}))
            .await
            .unwrap();
        assert_eq!(projects["projects"].as_array().unwrap().len(), 2);
        assert!(
            projects["projects"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["deviceId"] == "dev-remote")
        );
        assert_eq!(
            tools.call("list_harnesses", json!({})).await.unwrap()["harnesses"][0]["id"],
            "claude-code"
        );
        assert_eq!(
            tools
                .call("list_harnesses", json!({"device":"Worker"}))
                .await
                .unwrap()["harnesses"][0]["id"],
            "codex"
        );
        assert_eq!(
            tools
                .call("list_models", json!({"harness":"codex", "device":"Worker"}))
                .await
                .unwrap()["models"][0]["id"],
            "remote-model"
        );
        assert_eq!(
            tools
                .call("list_models", json!({"harness":"claude-code"}))
                .await
                .unwrap()["models"][0]["id"],
            "opus"
        );
        for args in [
            json!({"device":"Worker", "harness":"claude-code"}),
            json!({"device":"Worker", "harness":"cursor"}),
            json!({"device":"Laptop", "harness":"codex"}),
            json!({"device":"Laptop", "harness":"mock"}),
            json!({"device":"Worker", "harness":"codex", "model":"opus"}),
        ] {
            assert!(tools.call("create_chat", args).await.is_err());
            assert!(world.writes.lock().unwrap().is_empty());
        }
        let created = tools
            .call(
                "create_chat",
                json!({"device":"Worker", "harness":"codex", "model":"remote-model"}),
            )
            .await
            .unwrap();
        assert_eq!(created["harness"], "codex");
        assert_eq!(created["model"], "remote-model");
        for method in [methods::LIST_HARNESSES, methods::LIST_MODELS] {
            let broken = Arc::new(World {
                catalog_error: Some(method),
                ..Default::default()
            });
            let tools = self::tools(broken.clone(), Origin::default());
            let error = tools
                .call(
                    "create_chat",
                    json!({"device":"Worker", "model":"remote-model"}),
                )
                .await
                .unwrap_err();
            assert!(
                error.contains("dev-remote") && error.contains("catalog unavailable"),
                "{error}"
            );
            assert!(broken.writes.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn remote_send_selects_the_remote_default_harness() {
        let world = Arc::new(World {
            beta_remote: true,
            ..Default::default()
        });
        let tools = tools(world.clone(), Origin::default());
        tools
            .call("send_message", json!({"chat":"Beta", "text":"go"}))
            .await
            .unwrap();
        assert_eq!(
            world.reads.lock().unwrap().last().unwrap().1["targetDeviceId"],
            "dev-remote"
        );
        assert_eq!(
            world.writes.lock().unwrap().last().unwrap().1["command"]["request"]["harness"],
            "codex"
        );
    }

    #[tokio::test]
    async fn mixed_batch_preserves_order_and_errors_per_request() {
        let world = Arc::new(World::default());
        let tools = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: None,
                ..Default::default()
            },
        );
        let result = tools
            .call(
                "create_chats",
                json!({"requests":[
                    {"kind":"chat", "device":"Worker", "project":"comet"},
                    {"kind":"chat", "parent":"Alpha"},
                    {"kind":"side", "project":"space-1"},
                    {"kind":"bogus"}
                ]}),
            )
            .await
            .unwrap();
        let results = &result["results"];
        assert_eq!(results[0]["result"]["kind"], "chat");
        assert_eq!(results[0]["result"]["deviceId"], "dev-remote");
        assert_eq!(results[1]["isError"], true);
        assert_eq!(results[2]["result"]["kind"], "side");
        assert_eq!(results[2]["result"]["parentChatId"], "chat-alpha-1");
        assert_eq!(results[3]["isError"], true);
        for i in 0..4 {
            assert_eq!(results[i]["index"], i);
        }
        assert_eq!(world.writes.lock().unwrap().len(), 2);
    }

    struct DelayedTurn {
        world: World,
        sent: Mutex<Option<(i64, Instant, String)>>,
        reply_delay: Duration,
        never_reply: bool,
        message_id: Mutex<Option<String>>,
        no_transcript: bool,
        host_skew_millis: i64,
    }

    #[async_trait]
    impl RpcService for DelayedTurn {
        async fn handle(&self, method: &str, params: Value) -> Result<RpcReply, RpcError> {
            match method {
                methods::WATCH_CHATS => {
                    let reply = self.world.handle(method, params).await?;
                    let RpcReply::Stream(mut rows) = reply else {
                        unreachable!()
                    };
                    let mut rows = rows.next().await.unwrap();
                    if let Some((_, _, chat)) = self.sent.lock().unwrap().as_ref()
                        && chat != "chat-beta-2"
                    {
                        rows.as_array_mut().unwrap().push(json!({
                            "id": chat, "deviceId":"dev-remote", "archived":false,
                            "createdAt":chrono::Utc::now(), "config":{"harness":"codex", "sandbox":"workspace-write"}
                        }));
                    }
                    Ok(stream(rows))
                }
                methods::QUEUE_COMMAND => {
                    *self.message_id.lock().unwrap() =
                        params["command"]["messageId"].as_str().map(str::to_owned);
                    let reply = self.world.handle(method, params.clone()).await?;
                    *self.sent.lock().unwrap() = Some((
                        now_millis(),
                        Instant::now(),
                        params["chatId"].as_str().unwrap().into(),
                    ));
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    Ok(reply)
                }
                methods::WATCH_SESSIONS => {
                    let sent = self.sent.lock().unwrap().clone();
                    let Some((_, _, chat)) = sent else {
                        return Ok(stream(json!([])));
                    };
                    Ok(RpcReply::Stream(
                        futures::stream::once(async { json!([]) })
                            .chain(futures::stream::once(async move {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                json!([{"chatId":chat, "deviceId":"dev-remote", "status":"idle",
                                "updatedAt":chrono::Utc::now(), "lastCompletedTurn":"new-turn"}])
                            }))
                            .boxed(),
                    ))
                }
                methods::WATCH_DOC_MESSAGES => {
                    let sent = self.sent.lock().unwrap().clone();
                    let mut messages = json!([]);
                    if params["chatId"] == "chat-beta-2" {
                        let created_at = sent.as_ref().map_or_else(now_millis, |(t, _, _)| *t);
                        messages.as_array_mut().unwrap().push(json!({
                            "id":"previous-reply", "role":"assistant", "createdAt":created_at,
                            "deviceId":"dev-remote", "status":"complete", "parts":[{"kind":"text", "id":"t", "text":"old reply"}]
                        }));
                    }
                    if let Some(message_id) = self.message_id.lock().unwrap().clone() {
                        messages.as_array_mut().unwrap().push(json!({
                            "id":message_id, "role":"user", "createdAt":0, "deviceId":"dev-local",
                            "parts":[{"kind":"text", "id":"t", "text":"go"}]
                        }));
                    }
                    if self.no_transcript {
                        return Ok(RpcReply::Stream(futures::stream::empty().boxed()));
                    }
                    if let Some((timestamp, started, _)) = sent
                        && started.elapsed() >= self.reply_delay
                        && !self.never_reply
                    {
                        messages.as_array_mut().unwrap().push(json!({
                            "id":"new-reply", "role":"assistant", "createdAt":timestamp + self.host_skew_millis,
                            "deviceId":"dev-remote", "status":"complete", "parts":[{"kind":"text", "id":"t", "text":"new reply"}]
                        }));
                    }
                    Ok(stream(json!({"reset":messages})))
                }
                _ => self.world.handle(method, params).await,
            }
        }
    }

    #[tokio::test]
    async fn a_send_to_a_sleeping_host_still_goes_out() {
        let world = Arc::new(World {
            beta_remote: true,
            remote_dark: true,
            ..Default::default()
        });
        let tools = tools(world.clone(), Origin::default());
        let result = tools
            .call("send_message", json!({"chat":"Beta", "text":"go"}))
            .await
            .unwrap();
        assert_eq!(result["sent"]["delivery"], "run");
        {
            let writes = world.writes.lock().unwrap();
            let (method, params) = writes.last().unwrap();
            assert_eq!(method, methods::QUEUE_COMMAND);
            assert!(params.get("targetDeviceId").is_none(), "a local doc write, which wakes the host");
        }
        let read = tools
            .call("read_chat", json!({"chat":"Beta"}))
            .await
            .unwrap();
        assert!(read["total"].as_u64().unwrap() > 0);
        let info = tools.call("get_chat", json!({"chat":"Beta"})).await.unwrap();
        assert!(info["messageCount"].as_u64().unwrap() > 0);
    }

    #[tokio::test]
    async fn wait_allows_a_missing_session_and_a_late_remote_transcript() {
        for create in [true, false] {
            let service = Arc::new(DelayedTurn {
                world: World {
                    beta_remote: true,
                    ..Default::default()
                },
                sent: Mutex::new(None),
                reply_delay: Duration::from_millis(450),
                never_reply: false,
                message_id: Mutex::new(None),
                no_transcript: false,
                host_skew_millis: 0,
            });
            let tools = Tools::new(Arc::new(Zeron::with_client(
                memory_client(service),
                Origin::default(),
            )));
            let (name, args) = if create {
                (
                    "create_chat",
                    json!({"kind":"chat", "device":"Worker", "prompt":"go", "wait":true, "timeout_secs":2}),
                )
            } else {
                (
                    "send_message",
                    json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":2}),
                )
            };
            let result = tools.call(name, args).await.unwrap();
            assert_eq!(result["turn"]["outcome"], "completed", "{result}");
            assert_eq!(
                result["turn"]["replies"].as_array().unwrap().len(),
                1,
                "{result}"
            );
            assert_eq!(result["turn"]["replies"][0]["text"], "new reply");
        }
    }

    #[tokio::test]
    async fn standalone_wait_after_nonblocking_send_keeps_the_send_baseline() {
        for create in [true, false] {
            let service = Arc::new(DelayedTurn {
                world: World {
                    beta_remote: true,
                    ..Default::default()
                },
                sent: Mutex::new(None),
                reply_delay: Duration::from_millis(450),
                never_reply: false,
                message_id: Mutex::new(None),
                no_transcript: false,
                host_skew_millis: 0,
            });
            let tools = Tools::new(Arc::new(Zeron::with_client(
                memory_client(service),
                Origin::default(),
            )));
            let sent = if create {
                tools
                    .call(
                        "create_chat",
                        json!({"kind":"chat", "device":"Worker", "prompt":"go", "wait":false}),
                    )
                    .await
                    .unwrap()
            } else {
                tools
                    .call(
                        "send_message",
                        json!({"chat":"Beta", "text":"go", "wait":false}),
                    )
                    .await
                    .unwrap()
            };
            let result = tools
                .call(
                    "wait_for_turn",
                    json!({"chat":sent["chatId"], "timeout_secs":2}),
                )
                .await
                .unwrap();
            assert_eq!(result["turn"]["outcome"], "completed", "{result}");
            assert_eq!(result["turn"]["replies"].as_array().unwrap().len(), 1);
            assert_eq!(result["turn"]["replies"][0]["text"], "new reply");
        }
    }

    #[tokio::test]
    async fn an_unreadable_transcript_never_makes_a_send_fail() {
        let service = Arc::new(DelayedTurn {
            world: World {
                beta_remote: true,
                ..Default::default()
            },
            sent: Mutex::new(None),
            reply_delay: Duration::ZERO,
            never_reply: false,
            message_id: Mutex::new(None),
            no_transcript: true,
            host_skew_millis: 0,
        });
        let tools = Tools::new(Arc::new(Zeron::with_client(
            memory_client(service.clone()),
            Origin::default(),
        )));
        let sent = tools
            .call("send_message", json!({"chat":"Beta", "text":"go"}))
            .await
            .expect("delivery reads nothing");
        assert_eq!(sent["sent"]["delivery"], "run");
        assert!(service.sent.lock().unwrap().is_some());

        let waited = tools
            .call(
                "send_message",
                json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":1}),
            )
            .await
            .expect("a wait that can't follow the turn doesn't undo the send");
        assert_eq!(waited["sent"]["delivery"], "run", "{waited}");
        assert!(
            waited["turn"]["transcriptError"]
                .as_str()
                .is_some_and(|e| e.contains("stream ended")),
            "{waited}"
        );
        assert_eq!(waited["turn"]["replies"], json!([]));

        let chat = tools
            .call("get_chat", json!({"chat":"Beta"}))
            .await
            .unwrap();
        assert!(chat["transcriptError"].is_string(), "{chat}");
        assert_eq!(chat["id"], "chat-beta-2");
    }

    #[tokio::test]
    async fn an_older_host_sending_everything_reads_the_same_as_a_window() {
        let world = Arc::new(World::default());
        let tools = tools(world, Origin::default());
        let read = tools
            .call("read_chat", json!({"chat":"Beta", "limit":1}))
            .await
            .unwrap();
        assert_eq!(read["total"], 2);
        assert_eq!(read["returned"], 1);
        assert_eq!(read["olderRemaining"], 1);
        assert_eq!(read["messages"][0]["id"], "a1");
    }

    #[tokio::test]
    async fn wait_returns_the_reply_from_a_host_whose_clock_is_behind() {
        for create in [true, false] {
            let service = Arc::new(DelayedTurn {
                world: World {
                    beta_remote: true,
                    ..Default::default()
                },
                sent: Mutex::new(None),
                reply_delay: Duration::from_millis(100),
                never_reply: false,
                message_id: Mutex::new(None),
                no_transcript: false,
                host_skew_millis: -30_000,
            });
            let tools = Tools::new(Arc::new(Zeron::with_client(
                memory_client(service),
                Origin::default(),
            )));
            let (name, args) = if create {
                (
                    "create_chat",
                    json!({"kind":"chat", "device":"Worker", "prompt":"go", "wait":true, "timeout_secs":2}),
                )
            } else {
                (
                    "send_message",
                    json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":2}),
                )
            };
            let result = tools.call(name, args).await.unwrap();
            assert_eq!(result["turn"]["outcome"], "completed", "{result}");
            let replies = result["turn"]["replies"].as_array().unwrap();
            assert!(replies.iter().any(|r| r["text"] == "new reply"), "{result}");
        }
    }

    #[tokio::test]
    async fn completed_session_without_new_transcript_times_out_without_old_reply() {
        let service = Arc::new(DelayedTurn {
            world: World {
                beta_remote: true,
                ..Default::default()
            },
            sent: Mutex::new(None),
            message_id: Mutex::new(None),
            no_transcript: false,
            reply_delay: Duration::ZERO,
            never_reply: true,
            host_skew_millis: 0,
        });
        let tools = Tools::new(Arc::new(Zeron::with_client(
            memory_client(service),
            Origin::default(),
        )));
        let result = tools
            .call(
                "send_message",
                json!({"chat":"Beta", "text":"go", "wait":true, "timeout_secs":1}),
            )
            .await
            .unwrap();
        assert_eq!(result["turn"]["outcome"], "timedOut");
        assert_eq!(result["turn"]["replies"], json!([]));
    }

    #[tokio::test]
    async fn remote_replies_do_not_require_synchronized_clocks() {
        for host_skew_millis in [-1_000, 1_000] {
            for wait in [true, false] {
                let service = Arc::new(DelayedTurn {
                    world: World {
                        beta_remote: true,
                        ..Default::default()
                    },
                    sent: Mutex::new(None),
                    reply_delay: Duration::from_millis(450),
                    never_reply: false,
                    message_id: Mutex::new(None),
                    no_transcript: false,
                    host_skew_millis,
                });
                let tools = Tools::new(Arc::new(Zeron::with_client(
                    memory_client(service),
                    Origin::default(),
                )));
                let sent = tools
                    .call(
                        "send_message",
                        json!({
                            "chat":"Beta", "text":"go", "wait":wait, "timeout_secs":2
                        }),
                    )
                    .await
                    .unwrap();
                let result = if wait {
                    sent
                } else {
                    tools
                        .call(
                            "wait_for_turn",
                            json!({
                                "chat":sent["chatId"], "timeout_secs":2
                            }),
                        )
                        .await
                        .unwrap()
                };
                assert_eq!(
                    result["turn"]["outcome"], "completed",
                    "offset={host_skew_millis}, wait={wait}: {result}"
                );
                assert_eq!(
                    result["turn"]["replies"].as_array().unwrap().len(),
                    1,
                    "{result}"
                );
                assert_eq!(result["turn"]["replies"][0]["id"], "new-reply");
            }
        }
    }

    #[tokio::test]
    async fn initialize_and_list_over_jsonrpc() {
        let world = Arc::new(World::default());
        let rule = "with `create_chats` (or `create_chat`).";
        for side_chats_only in [true, false] {
            let origin = Origin {
                side_chats_only,
                ..Default::default()
            };
            let init = crate::jsonrpc::handle_request(
                &tools(world.clone(), origin),
                json!(1),
                "initialize",
                json!({}),
            )
            .await;
            let instructions = init["result"]["instructions"].as_str().unwrap();
            assert_eq!(instructions.ends_with(rule), side_chats_only);
        }
        let tools = tools(world, Origin::default());
        let init = crate::jsonrpc::handle_request(
            &tools,
            json!(1),
            "initialize",
            json!({ "protocolVersion": "2025-03-26" }),
        )
        .await;
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "cielon");
        let list =
            crate::jsonrpc::handle_request(&tools, json!(2), "tools/list", Value::Null).await;
        assert!(list["result"]["tools"].as_array().unwrap().len() >= 10);
        let bad = crate::jsonrpc::handle_request(
            &tools,
            json!(3),
            "tools/call",
            json!({ "name": "nope" }),
        )
        .await;
        assert_eq!(bad["error"]["code"], -32602);
        let whoami = crate::jsonrpc::handle_request(
            &tools,
            json!(4),
            "tools/call",
            json!({ "name": "whoami" }),
        )
        .await;
        assert_eq!(whoami["result"]["isError"], false);
        assert_eq!(
            whoami["result"]["structuredContent"]["localDeviceId"],
            "dev-local"
        );
    }

    #[tokio::test]
    async fn pooled_mcp_meta_tools_and_dynamic_instructions() {
        use crate::pool::{
            ExternalMcpPool, PoolFuture, PooledCallResult, PooledServerInfo, PooledToolSchema,
            PooledToolSummary,
        };

        struct FakePool;

        impl ExternalMcpPool for FakePool {
            fn list_servers(&self) -> PoolFuture<Vec<PooledServerInfo>> {
                Box::pin(async {
                    vec![
                        PooledServerInfo {
                            id: "srv-slack".into(),
                            agent_name: "slack".into(),
                            name: "Slack".into(),
                            account: None,
                            status: "connected".into(),
                            transport: "http".into(),
                            ready: true,
                            tool_count: Some(2),
                            error: None,
                        },
                        PooledServerInfo {
                            id: "srv-linear".into(),
                            agent_name: "linear".into(),
                            name: "Linear".into(),
                            account: None,
                            status: "needsAuth".into(),
                            transport: "http".into(),
                            ready: false,
                            tool_count: None,
                            error: None,
                        },
                    ]
                })
            }

            fn ready_server_names(&self) -> Vec<String> {
                vec!["slack".into()]
            }

            fn list_tools(
                &self,
                _scope: &crate::pool::SessionScope,
                server: Option<String>,
                search: Option<String>,
                _refresh: bool,
            ) -> PoolFuture<Result<Vec<PooledToolSummary>, String>> {
                Box::pin(async move {
                    let all = vec![
                        PooledToolSummary {
                            server: "slack".into(),
                            name: "slack_send_message".into(),
                            description: "Send a message to a Slack channel".into(),
                        },
                        PooledToolSummary {
                            server: "slack".into(),
                            name: "slack_add_reaction".into(),
                            description: "Add an emoji reaction".into(),
                        },
                    ];
                    let needle = search.map(|s| s.to_ascii_lowercase());
                    Ok(all
                        .into_iter()
                        .filter(|t| server.as_deref().is_none_or(|s| t.server == s))
                        .filter(|t| {
                            needle.as_deref().is_none_or(|q| {
                                t.name.to_ascii_lowercase().contains(q)
                                    || t.description.to_ascii_lowercase().contains(q)
                            })
                        })
                        .collect())
                })
            }

            fn tool_schema(
                &self,
                _scope: &crate::pool::SessionScope,
                server: String,
                tool: String,
            ) -> PoolFuture<Result<PooledToolSchema, String>> {
                Box::pin(async move {
                    if server == "slack" && tool == "slack_send_message" {
                        Ok(PooledToolSchema {
                            server,
                            name: tool,
                            description: "Send a message to a Slack channel".into(),
                            input_schema: json!({
                                "type": "object",
                                "properties": {
                                    "channel": { "type": "string" },
                                    "text": { "type": "string" }
                                },
                                "required": ["channel", "text"]
                            }),
                        })
                    } else {
                        Err(format!("unknown tool {server}:{tool}"))
                    }
                })
            }

            fn call_tool(
                &self,
                _scope: &crate::pool::SessionScope,
                server: String,
                tool: String,
                arguments: Value,
            ) -> PoolFuture<Result<PooledCallResult, String>> {
                Box::pin(async move {
                    if server == "slack" && tool == "slack_send_message" {
                        if arguments.get("text").and_then(Value::as_str) == Some("boom") {
                            return Ok(PooledCallResult {
                                content: vec![json!({"type": "text", "text": "channel_not_found"})],
                                structured_content: None,
                                is_error: true,
                            });
                        }
                        Ok(PooledCallResult {
                            content: vec![json!({"type": "text", "text": "ok"})],
                            structured_content: Some(json!({"ts": "123.456", "echo": arguments})),
                            is_error: false,
                        })
                    } else {
                        Err(format!("unknown tool {server}:{tool}"))
                    }
                })
            }
        }

        let world = Arc::new(World::default());
        let plain = tools(world.clone(), Origin::default());
        let plain_list =
            crate::jsonrpc::handle_request(&plain, json!(1), "tools/list", Value::Null).await;
        let plain_names: Vec<&str> = plain_list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(!plain_names.contains(&"mcp_tools"));
        assert!(!plain_names.contains(&"mcp_call"));

        let client = memory_client(world);
        let pooled = Tools::with_pool(
            Arc::new(Zeron::with_client(client, Origin::default())),
            Some(Arc::new(FakePool)),
        );
        let pooled_list =
            crate::jsonrpc::handle_request(&pooled, json!(2), "tools/list", Value::Null).await;
        let pooled_bytes = serde_json::to_vec(&pooled_list["result"]["tools"]).unwrap().len();
        assert!(
            pooled_bytes < 48_000,
            "tools/list with pooled meta-tools must stay well under Antigravity's eager cap, got {pooled_bytes} bytes"
        );
        let pooled_names: Vec<&str> = pooled_list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(pooled_names.contains(&"mcp_tools"));
        assert!(pooled_names.contains(&"mcp_call"));

        let init = crate::jsonrpc::handle_request(&pooled, json!(1), "initialize", json!({})).await;
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(
            instructions.contains("slack"),
            "connected external server must be named in instructions: {instructions}"
        );
        assert!(
            instructions.contains("cielon mcp"),
            "CLI instructions must be included: {instructions}"
        );

        let listed = pooled
            .call("mcp_tools", json!({ "server": "slack", "search": "send" }))
            .await
            .unwrap();
        let found = listed["tools"].as_array().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["name"], "slack_send_message");

        assert!(pooled.call("mcp_tools", json!({ "tool": "slack_send_message" })).await.is_err());
        let schema = pooled
            .call("mcp_tools", json!({ "server": "slack", "tool": "slack_send_message" }))
            .await
            .unwrap();
        assert_eq!(schema["inputSchema"]["required"], json!(["channel", "text"]));

        let ok = pooled
            .call(
                "mcp_call",
                json!({ "server": "slack", "tool": "slack_send_message", "arguments": { "channel": "C1", "text": "hi" } }),
            )
            .await
            .unwrap();
        assert_eq!(ok["structuredContent"]["ts"], "123.456");

        let err = pooled
            .call(
                "mcp_call",
                json!({ "server": "slack", "tool": "slack_send_message", "arguments": { "channel": "C1", "text": "boom" } }),
            )
            .await
            .unwrap_err();
        assert!(err.contains("channel_not_found"), "unexpected err: {err}");
    }

    #[test]
    fn batch_auto_writer_promotion_isolates_concurrent_writers_without_overriding_explicit_or_read_only() {
        let board = cielon_proto::MissionBoard {
            tasks: vec![
                cielon_proto::MissionTask {
                    id: "t-impl".into(),
                    role: cielon_proto::MissionRole::Implementer,
                    isolation: cielon_proto::TaskIsolation::Auto,
                    ..Default::default()
                },
                cielon_proto::MissionTask {
                    id: "t-scout".into(),
                    role: cielon_proto::MissionRole::Scout,
                    isolation: cielon_proto::TaskIsolation::Auto,
                    ..Default::default()
                },
                cielon_proto::MissionTask {
                    id: "t-shared".into(),
                    role: cielon_proto::MissionRole::Implementer,
                    isolation: cielon_proto::TaskIsolation::Shared,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut boards = std::collections::HashMap::new();
        boards.insert(None, Some(board));

        // 1. Two local Navigator writers + explicit shared + reuse_worktree_of + explicit cwd +
        //    scout + reviewer + sub_navigator + cloud + invalid item: only the 2 auto/omitted
        //    local writers are promoted to Worktree, and parse error is preserved at its index.
        let mut mixed: Vec<Result<CreateChatArgs, serde_json::Error>> = vec![
            serde_json::from_value(json!({ "title": "W1", "prompt": "a" })),
            serde_json::from_value(json!({ "title": "W2", "task_id": "t-impl", "isolation": "auto", "prompt": "b" })),
            serde_json::from_value(json!({ "title": "Shared", "isolation": "shared", "prompt": "c" })),
            serde_json::from_value(json!({ "title": "Reuse", "reuse_worktree_of": "t-impl", "prompt": "d" })),
            serde_json::from_value(json!({ "title": "ExplicitCwd", "cwd": "/tmp/custom", "prompt": "e" })),
            serde_json::from_value(json!({ "title": "Scout", "role": "scout", "prompt": "f" })),
            serde_json::from_value(json!({ "title": "BoardScout", "task_id": "t-scout", "prompt": "g" })),
            serde_json::from_value(json!({ "title": "Reviewer", "role": "reviewer", "prompt": "h" })),
            serde_json::from_value(json!({ "title": "SubNav", "sub_navigator": true, "prompt": "i" })),
            serde_json::from_value(json!({ "title": "Cloud", "cloud": true, "prompt": "j" })),
            serde_json::from_value(json!({ "title": "BoardShared", "task_id": "t-shared", "prompt": "k" })),
            serde_json::from_value(json!({ "isolation": "not-a-valid-isolation" })),
        ];
        promote_batch_auto_writers(&mut mixed, true, &boards, None);
        assert_eq!(
            mixed[0].as_ref().unwrap().isolation,
            Some(cielon_proto::TaskIsolation::Worktree)
        );
        assert_eq!(
            mixed[1].as_ref().unwrap().isolation,
            Some(cielon_proto::TaskIsolation::Worktree)
        );
        assert_eq!(
            mixed[2].as_ref().unwrap().isolation,
            Some(cielon_proto::TaskIsolation::Shared)
        );
        assert_eq!(mixed[3].as_ref().unwrap().isolation, None);
        assert_eq!(mixed[4].as_ref().unwrap().isolation, None);
        assert_eq!(mixed[5].as_ref().unwrap().isolation, None);
        assert_eq!(mixed[6].as_ref().unwrap().isolation, None);
        assert_eq!(mixed[7].as_ref().unwrap().isolation, None);
        assert_eq!(mixed[8].as_ref().unwrap().isolation, None);
        assert_eq!(mixed[9].as_ref().unwrap().isolation, None);
        assert_eq!(mixed[10].as_ref().unwrap().isolation, None);
        assert!(mixed[11].is_err(), "parse error must stay intact at index 11");

        // 2. Single local writer + read-only scout + board-shared writer -> writer count is 1,
        //    so NO promotion occurs.
        let mut single: Vec<Result<CreateChatArgs, serde_json::Error>> = vec![
            serde_json::from_value(json!({ "title": "OnlyWriter", "prompt": "a" })),
            serde_json::from_value(json!({ "title": "Scout", "task_id": "t-scout", "prompt": "b" })),
            serde_json::from_value(json!({ "title": "Shared", "task_id": "t-shared", "prompt": "c" })),
        ];
        promote_batch_auto_writers(&mut single, true, &boards, None);
        assert_eq!(single[0].as_ref().unwrap().isolation, None);
        assert_eq!(single[1].as_ref().unwrap().isolation, None);
        assert_eq!(single[2].as_ref().unwrap().isolation, None);

        // 3. Non-Navigator origin with 2 explicit `isolation: auto` writers promotes both.
        let mut non_nav: Vec<Result<CreateChatArgs, serde_json::Error>> = vec![
            serde_json::from_value(json!({ "title": "A", "isolation": "auto" })),
            serde_json::from_value(json!({ "title": "B", "isolation": "auto" })),
        ];
        promote_batch_auto_writers(&mut non_nav, false, &boards, None);
        assert_eq!(
            non_nav[0].as_ref().unwrap().isolation,
            Some(cielon_proto::TaskIsolation::Worktree)
        );
        assert_eq!(
            non_nav[1].as_ref().unwrap().isolation,
            Some(cielon_proto::TaskIsolation::Worktree)
        );
    }

    #[tokio::test]
    async fn create_chats_promotes_concurrent_navigator_writers_to_worktree_and_queues_slots_cleanly() {
        let world = Arc::new(World {
            extra_chats: vec![json!({
                "id": "nav-batch-1",
                "deviceId": "dev-local",
                "title": "Captain",
                "archived": false,
                "spaceId": "space-1",
                "cwd": "/repo/main",
                "kind": "navigator",
                "createdAt": "2026-09-01T00:00:00Z",
                "config": { "harness": "claude-code", "model": null, "reasoning": null, "sandbox": "workspace-write" },
            })],
            mission_board: Mutex::new(Some(cielon_proto::MissionBoard {
                mission_id: "m1".into(),
                wave: 1,
                goal: "Batch test".into(),
                tasks: vec![
                    cielon_proto::MissionTask {
                        id: "t1".into(),
                        title: "Task 1".into(),
                        role: cielon_proto::MissionRole::Implementer,
                        isolation: cielon_proto::TaskIsolation::Auto,
                        ..Default::default()
                    },
                    cielon_proto::MissionTask {
                        id: "t2".into(),
                        title: "Task 2".into(),
                        role: cielon_proto::MissionRole::Implementer,
                        isolation: cielon_proto::TaskIsolation::Auto,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })),
            queued_for_slot: true,
            ..Default::default()
        });
        let tools = parent_tools(&world, "nav-batch-1");

        // Verify updated tool descriptions mention pipelined wake and engine slot queuing.
        let listed = tools.list();
        let create_chats_desc = listed
            .iter()
            .find(|t| t.name == "create_chats")
            .unwrap()
            .description;
        assert!(create_chats_desc.contains("wake: \"each\""), "{create_chats_desc}");
        assert!(create_chats_desc.contains("MaxConcurrent"), "{create_chats_desc}");

        let reply = tools
            .call(
                "create_chats",
                json!({
                    "requests": [
                        { "title": "W1", "task_id": "t1", "prompt": "implement part 1" },
                        { "title": "W2", "task_id": "t2", "prompt": "implement part 2" },
                        { "title": "Scout", "role": "scout", "prompt": "read code" },
                    ]
                }),
            )
            .await
            .unwrap();
        let results = reply["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        for item in results {
            assert_eq!(item["isError"], false, "{item}");
            assert_eq!(item["result"]["status"], "queued", "{item}");
            assert_eq!(item["result"]["queuedForSlot"], true, "{item}");
            assert!(
                item["result"]["note"]
                    .as_str()
                    .unwrap()
                    .contains("Queued for the next available worker slot"),
                "{item}"
            );
        }

        // Inspect MUTATE CreateChat calls: the 2 writers got isolation="worktree", scout stayed "shared".
        let writes = world.writes.lock().unwrap().clone();
        let creates: Vec<&Value> = writes
            .iter()
            .filter(|(m, p)| m == methods::MUTATE && p["op"] == "createChat")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(creates.len(), 3);
        let worktree_count = creates.iter().filter(|p| p["isolation"] == "worktree").count();
        let shared_count = creates.iter().filter(|p| p["isolation"] == "shared").count();
        assert_eq!(worktree_count, 2, "both writers promoted to worktree: {creates:?}");
        assert_eq!(shared_count, 1, "scout stays shared: {creates:?}");

        // Queued-for-slot tasks MUST use UPDATE_DELEGATED_TASK action="enqueueSlot", NOT QUEUE_COMMAND!
        assert!(
            !writes.iter().any(|(m, _)| m == methods::QUEUE_COMMAND),
            "queued-for-slot tasks must not call queue_command directly"
        );
        let enqueued: Vec<&Value> = writes
            .iter()
            .filter(|(m, p)| m == methods::UPDATE_DELEGATED_TASK && p["action"] == "enqueueSlot")
            .map(|(_, p)| p)
            .collect();
        assert_eq!(enqueued.len(), 3, "all 3 queued tasks attached slot commands");

        // Mission Board tasks MUST remain Planned with attempts == 0 (commit_worker_dispatch skipped).
        let board = world.mission_board.lock().unwrap().clone().unwrap();
        assert_eq!(board.task("t1").unwrap().status, cielon_proto::MissionTaskStatus::Planned);
        assert_eq!(board.task("t1").unwrap().attempts, 0);
        assert_eq!(board.task("t2").unwrap().status, cielon_proto::MissionTaskStatus::Planned);
        assert_eq!(board.task("t2").unwrap().attempts, 0);
    }

    #[tokio::test]
    async fn message_navigator_visibility_depends_on_child_delegation() {
        let world = Arc::new(World::default());
        let child = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-beta-2".into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Child,
                ..Default::default()
            },
        );
        let parent = parent_tools(&world, "chat-alpha-1");
        let off = tools(
            world.clone(),
            Origin {
                chat_id: Some("chat-alpha-1".into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Off,
                ..Default::default()
            },
        );

        assert!(child.has(delegation::MESSAGE_NAVIGATOR));
        let def = child
            .list()
            .into_iter()
            .find(|t| t.name == delegation::MESSAGE_NAVIGATOR)
            .expect("message_navigator listed for Delegation::Child");
        assert!(def.description.contains("suggest_role"));
        assert_eq!(def.input_schema["required"], json!(["message"]));
        assert_eq!(
            def.input_schema["properties"]["suggest_role"]["type"],
            json!("string")
        );

        assert!(!parent.has(delegation::MESSAGE_NAVIGATOR));
        assert!(!off.has(delegation::MESSAGE_NAVIGATOR));
        let err = parent
            .call(delegation::MESSAGE_NAVIGATOR, json!({ "message": "hi" }))
            .await
            .unwrap_err();
        assert!(err.contains("unknown tool"), "{err}");
    }

    #[tokio::test]
    async fn message_navigator_delivers_to_ancestor_navigator_with_suggest_role_and_respects_steerability() {
        let base_chats = vec![
            json!({
                "id": "nav-root",
                "deviceId": "dev-local",
                "title": "Mission Polish",
                "archived": false,
                "spaceId": "space-1",
                "cwd": "/repo/main",
                "kind": "navigator",
                "createdAt": "2026-09-01T00:00:00Z",
                "config": { "harness": "claude-code", "model": "opus", "sandbox": "read-only" }
            }),
            json!({
                "id": "mid-worker",
                "deviceId": "dev-local",
                "title": "Middle Worker",
                "archived": false,
                "parentChatId": "nav-root",
                "childKind": "subagent",
                "createdAt": "2026-09-01T00:00:01Z",
                "config": { "harness": "claude-code", "sandbox": "workspace-write" }
            }),
            json!({
                "id": "leaf-worker",
                "deviceId": "dev-local",
                "title": "Leaf Worker",
                "archived": false,
                "parentChatId": "mid-worker",
                "childKind": "subagent",
                "createdAt": "2026-09-01T00:00:02Z",
                "config": { "harness": "claude-code", "sandbox": "workspace-write" }
            }),
        ];

        // 1. Idle ancestor Navigator -> delivered via Run with formatted header + suggest_role.
        let world_idle = Arc::new(World {
            extra_chats: base_chats.clone(),
            ..Default::default()
        });
        let leaf = tools(
            world_idle.clone(),
            Origin {
                chat_id: Some("leaf-worker".into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Child,
                ..Default::default()
            },
        );
        let reply = leaf
            .call(
                delegation::MESSAGE_NAVIGATOR,
                json!({
                    "message": "Found a CSS regression in the navbar",
                    "suggest_role": "ui-and-visual-specialist"
                }),
            )
            .await
            .unwrap();
        assert_eq!(reply["navigatorChatId"], "nav-root");
        assert_eq!(reply["navigatorTitle"], "Mission Polish");
        assert_eq!(reply["sent"]["delivery"], "run");
        let writes = world_idle.writes.lock().unwrap().clone();
        let (method, params) = writes.last().unwrap();
        assert_eq!(method, methods::QUEUE_COMMAND);
        assert_eq!(params["chatId"], "nav-root");
        assert_eq!(params["command"]["kind"], "run");
        let prompt = params["command"]["request"]["prompt"].as_str().unwrap();
        assert!(prompt.contains("[Subagent ping from Leaf Worker (leaf-wor)]"), "{prompt}");
        assert!(prompt.contains("[Suggested Fleet role: ui-and-visual-specialist]"), "{prompt}");
        assert!(prompt.contains("Found a CSS regression in the navbar"), "{prompt}");

        // 2. Working + steerable (claude-code step-boundary) Navigator -> delivered via Steer.
        let world_steer = Arc::new(World {
            extra_chats: base_chats.clone(),
            sessions: vec![json!({
                "chatId": "nav-root",
                "deviceId": "dev-local",
                "status": "working",
                "updatedAt": chrono::Utc::now().to_rfc3339(),
            })],
            ..Default::default()
        });
        let leaf_steer = tools(
            world_steer.clone(),
            Origin {
                chat_id: Some("leaf-worker".into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Child,
                ..Default::default()
            },
        );
        let steered = leaf_steer
            .call(
                delegation::MESSAGE_NAVIGATOR,
                json!({ "message": "Urgent API break" }),
            )
            .await
            .unwrap();
        assert_eq!(steered["sent"]["delivery"], "steer");
        let writes = world_steer.writes.lock().unwrap().clone();
        assert_eq!(writes.last().unwrap().0, methods::QUEUE_COMMAND);
        assert_eq!(writes.last().unwrap().1["command"]["kind"], "steer");

        // 3. Working + unsteerable (codex turn-boundary) Navigator -> delivered via QueueMessage.
        let mut unsteerable_chats = base_chats;
        unsteerable_chats[0]["config"]["harness"] = json!("codex");
        let world_queue = Arc::new(World {
            extra_chats: unsteerable_chats,
            sessions: vec![json!({
                "chatId": "nav-root",
                "deviceId": "dev-local",
                "status": "working",
                "updatedAt": chrono::Utc::now().to_rfc3339(),
            })],
            ..Default::default()
        });
        let leaf_queue = tools(
            world_queue.clone(),
            Origin {
                chat_id: Some("leaf-worker".into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Child,
                ..Default::default()
            },
        );
        let queued = leaf_queue
            .call(
                delegation::MESSAGE_NAVIGATOR,
                json!({ "message": "Hold for next turn" }),
            )
            .await
            .unwrap();
        assert_eq!(queued["sent"]["delivery"], "queue");
        let writes = world_queue.writes.lock().unwrap().clone();
        assert_eq!(writes.last().unwrap().0, methods::QUEUE_MESSAGE);
        assert_eq!(writes.last().unwrap().1["chatId"], "nav-root");
    }

    #[tokio::test]
    async fn subagent_send_message_to_navigator_alias_resolves_without_peer_flag() {
        let world = Arc::new(World {
            extra_chats: vec![
                json!({
                    "id": "nav-parent",
                    "deviceId": "dev-local",
                    "title": "Captain",
                    "archived": false,
                    "kind": "navigator",
                    "createdAt": "2026-09-01T00:00:00Z",
                    "config": { "harness": "claude-code", "sandbox": "read-only" }
                }),
                json!({
                    "id": "sub-worker",
                    "deviceId": "dev-local",
                    "title": "Sub Worker",
                    "archived": false,
                    "parentChatId": "nav-parent",
                    "childKind": "subagent",
                    "createdAt": "2026-09-01T00:00:01Z",
                    "config": { "harness": "claude-code", "sandbox": "workspace-write" }
                }),
            ],
            ..Default::default()
        });
        let child = tools(
            world.clone(),
            Origin {
                chat_id: Some("sub-worker".into()),
                device_id: Some("dev-local".into()),
                delegation: Delegation::Child,
                ..Default::default()
            },
        );

        for alias in ["@navigator", "Navigator"] {
            let reply = child
                .call(
                    "send_message",
                    json!({ "chat": alias, "text": "need reviewer on auth diff" }),
                )
                .await
                .unwrap();
            assert_eq!(reply["chatId"], "nav-parent");
            assert_eq!(reply["title"], "Captain");
        }

        // Unrelated chat still requires peer: true.
        let refused = child
            .call(
                "send_message",
                json!({ "chat": "chat-alpha-1", "text": "unrelated" }),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("peer: true"), "{refused}");
    }

    #[tokio::test]
    async fn regular_chat_create_chat_with_role_resolves_fleet_preset_defaults() {
        let world = Arc::new(World {
            crew_reply: Some(json!({
                "preset": {
                    "id": "studio-fleet",
                    "name": "Studio Fleet",
                    "roles": [
                        {
                            "role": "ui-and-visual-specialist",
                            "description": "Polishes layout, spacing, and visual hierarchy.",
                            "defaultIsolation": "worktree",
                            "preferred": [
                                {
                                    "harness": "claude-code",
                                    "model": "sonnet",
                                    "reasoning": "high"
                                }
                            ]
                        }
                    ]
                },
                "maxDepth": 1,
                "workerAccess": "inherit",
                "harnesses": [
                    { "harness": "claude-code", "connected": true, "headroom": "healthy" }
                ]
            })),
            ..Default::default()
        });
        // `chat-alpha-1` is a regular (non-Navigator) chat.
        let regular = parent_tools(&world, "chat-alpha-1");
        let reply = regular
            .call(
                "create_chat",
                json!({
                    "role": "ui-and-visual-specialist",
                    "prompt": "fix the header alignment"
                }),
            )
            .await
            .unwrap();
        assert_eq!(reply["harness"], "claude-code");
        assert_eq!(reply["model"], "sonnet");
        assert_eq!(reply["reasoning"], "high");

        let writes = world.writes.lock().unwrap().clone();
        let create = writes
            .iter()
            .find(|(m, p)| m == methods::MUTATE && p["op"] == "createChat")
            .map(|(_, p)| p)
            .expect("createChat recorded");
        assert_eq!(create["isolation"], "worktree");
        assert_eq!(create["config"]["model"], "sonnet");
        assert_eq!(create["config"]["reasoning"], "high");

        let run = writes
            .iter()
            .find(|(m, _)| m == methods::QUEUE_COMMAND)
            .map(|(_, p)| p)
            .expect("Run command recorded");
        let sent_prompt = run["command"]["request"]["prompt"].as_str().unwrap();
        assert!(
            sent_prompt.starts_with(
                "[Fleet role: ui-and-visual-specialist — Polishes layout, spacing, and visual hierarchy.]\n\nfix the header alignment"
            ),
            "{sent_prompt}"
        );
    }
}
