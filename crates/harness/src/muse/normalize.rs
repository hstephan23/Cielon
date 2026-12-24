use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use cielon_proto::{AgentEvent, DoneStatus, TodoItem, TodoStatus, ToolCall, ToolDiff};

const SHADOWED_TOOLS: &[&str] = &["subagent_spawn", "request_user_input"];

#[derive(Default)]
pub(super) struct Normalizer {
    revisions: HashMap<String, i64>,
    kinds: HashMap<String, String>,
    emitted: HashMap<String, String>,
    wrote_text: bool,
    last_message: Option<String>,
    announced: HashSet<String>,
    finished: HashSet<String>,
    pub running_subagents: HashSet<String>,
    subagent_usage: HashMap<String, cielon_proto::ApiUsage>,
    pub model: Option<String>,
}

impl Normalizer {
    pub fn reset(&mut self) {
        let running = std::mem::take(&mut self.running_subagents);
        let subagent_usage = std::mem::take(&mut self.subagent_usage);
        let model = self.model.take();
        *self = Self::default();
        self.running_subagents = running;
        self.subagent_usage = subagent_usage;
        self.model = model;
    }

    pub fn item(&mut self, item: &Value) -> Vec<AgentEvent> {
        let id = string(item, "itemId");
        if id.is_empty() {
            return vec![];
        }
        let revision = item["revision"].as_i64().unwrap_or(0);
        if self.revisions.get(id).is_some_and(|seen| *seen >= revision) {
            return vec![];
        }
        self.revisions.insert(id.into(), revision);
        self.kinds.insert(id.into(), string(item, "kind").into());
        match string(item, "kind") {
            "agentMessage" => {
                let text = string(item, "text");
                self.text(id, text, false)
            }
            "reasoning" => {
                let text = reasoning_text(item);
                self.text(id, &text, true)
            }
            "toolCall" | "userShell" => self.tool(id, item),
            "subagent" => self.subagent(id, item),
            "workflow" => self.workflow(id, item),
            _ => vec![],
        }
    }

    pub fn delta(&mut self, params: &Value) -> Vec<AgentEvent> {
        let id = string(params, "itemId");
        let kind = self.kinds.get(id).map(String::as_str);
        let delta = string(params, "delta");
        if id.is_empty() || delta.is_empty() || self.finished.contains(id) {
            return vec![];
        }
        let field = params["field"].as_str().unwrap_or("text");
        let reasoning = match (field, kind) {
            ("text", Some("reasoning")) => true,
            ("text", _) => false,
            (field, _) if field.starts_with("summary.") => true,
            _ => return vec![],
        };
        let mut so_far = self.emitted.get(id).cloned().unwrap_or_default();
        if reasoning && field.starts_with("summary.") && !so_far.is_empty() {
            let index: usize = field[8..].parse().unwrap_or(0);
            let parts = so_far.split("\n\n").count();
            if index >= parts {
                so_far.push_str("\n\n");
            }
        }
        so_far.push_str(delta);
        self.text(id, &so_far, reasoning)
    }

    fn text(&mut self, id: &str, text: &str, reasoning: bool) -> Vec<AgentEvent> {
        let previous = self.emitted.entry(id.into()).or_default();
        let Some(suffix) = text.strip_prefix(previous.as_str()) else {
            return vec![];
        };
        if suffix.is_empty() {
            return vec![];
        }
        let mut suffix = suffix.to_string();
        let first = previous.is_empty();
        *previous = text.into();
        if reasoning {
            return vec![AgentEvent::ReasoningDelta { text: suffix }];
        }
        if first && self.wrote_text && self.last_message.as_deref() != Some(id) {
            suffix.insert_str(0, "\n\n");
        }
        self.wrote_text = true;
        self.last_message = Some(id.into());
        vec![AgentEvent::TextDelta { text: suffix }]
    }

    fn tool(&mut self, id: &str, item: &Value) -> Vec<AgentEvent> {
        let tool = string(item, "tool");
        let status = string(item, "status");
        let failed = status == "failed";
        if SHADOWED_TOOLS.contains(&tool) && !failed {
            return vec![];
        }
        let args = arguments(item);
        let mut events = Vec::new();
        if !self.announced.contains(id) && (args.is_some() || status != "inProgress") {
            self.announced.insert(id.into());
            let call = if string(item, "kind") == "userShell" {
                ToolCall::Exec {
                    command: string(item, "commandText").into(),
                }
            } else {
                tool_call(tool, args.as_ref().unwrap_or(&Value::Null))
            };
            events.push(AgentEvent::ToolCall {
                id: id.into(),
                call,
            });
        }
        if status != "inProgress" && self.announced.contains(id) && self.finished.insert(id.into())
        {
            let output = item["visibleOutput"]
                .as_str()
                .or_else(|| item["failureReason"].as_str())
                .map(|text| cap(text, 16384));
            let diff = (!failed && status == "completed")
                .then(|| diff(tool, args.as_ref()?))
                .flatten();
            events.push(AgentEvent::ToolResult {
                id: id.into(),
                is_error: status != "completed"
                    || item["exitCode"].as_i64().is_some_and(|c| c != 0),
                output,
                diff,
                preview_paths: Vec::new(),
                image_payloads: Vec::new(),
                exit_code: None,
            });
        }
        events
    }

    fn item_usage(&mut self, id: &str, item: &Value) -> Option<AgentEvent> {
        let usage = item.get("usage").filter(|u| u.is_object())?;
        let input = usage["promptTokens"]
            .as_u64()
            .or_else(|| usage["inputTokens"].as_u64())
            .unwrap_or(0);
        let output = usage["outputTokens"].as_u64().unwrap_or(0);
        let read = usage["cacheReadTokens"]
            .as_u64()
            .or_else(|| usage["cachedTokens"].as_u64())
            .unwrap_or(0)
            .min(input);
        let write = usage["cacheWriteTokens"]
            .as_u64()
            .unwrap_or(0)
            .min(input - read);
        let cost_nanos = crate::api_usage::nanos(&item["cost"]["usd"])
            .max(crate::api_usage::nanos(&usage["cost"]["usd"]));
        let now = cielon_proto::ApiUsage {
            input: input - read - write,
            cache_read: read,
            cache_write: write,
            output,
            cost_nanos,
            ..Default::default()
        };
        let previous = self.subagent_usage.entry(id.to_owned()).or_default();
        let delta = crate::api_usage::delta(now, *previous);
        let model = item["modelId"]
            .as_str()
            .filter(|m| !m.is_empty())
            .or(self.model.as_deref())
            .unwrap_or_default();
        let event = crate::api_usage::event(model, delta);
        let billed_cost = match &event {
            Some(AgentEvent::ApiUsage { usage, .. }) => usage.cost_nanos,
            _ => 0,
        };
        previous.input = previous.input.max(now.input);
        previous.output = previous.output.max(now.output);
        previous.cache_read = previous.cache_read.max(now.cache_read);
        previous.cache_write = previous.cache_write.max(now.cache_write);
        previous.cost_nanos = previous
            .cost_nanos
            .saturating_add(billed_cost)
            .max(now.cost_nanos);
        event.map(|ev| AgentEvent::Subagent {
            parent_tool_use_id: id.to_owned(),
            event: Box::new(ev),
        })
    }

    fn subagent(&mut self, id: &str, item: &Value) -> Vec<AgentEvent> {
        let status = string(item, "status");
        let mut events = Vec::new();
        if self.announced.insert(id.into()) {
            let label = [string(item, "objective"), string(item, "role")]
                .into_iter()
                .find(|s| !s.trim().is_empty())
                .unwrap_or("Muse agent");
            events.push(AgentEvent::ToolCall {
                id: id.into(),
                call: ToolCall::Unknown {
                    name: format!("Agent: {}", label.trim()),
                    input: Some(json!({
                        "objective": item["objective"],
                        "role": item["role"],
                    })),
                },
            });
        }
        if let Some(usage) = self.item_usage(id, item) {
            events.push(usage);
        }
        if status == "inProgress" {
            self.running_subagents.insert(id.into());
        } else {
            self.running_subagents.remove(id);
            if self.finished.insert(id.into()) {
                let output = item["result"]["summary"]
                    .as_str()
                    .or_else(|| item["finalSummary"].as_str())
                    .or_else(|| item["failureReason"].as_str())
                    .map(|text| cap(text, 16384));
                events.push(AgentEvent::ToolResult {
                    id: id.into(),
                    is_error: status != "completed",
                    output,
                    diff: None,
                    preview_paths: Vec::new(),
                    image_payloads: Vec::new(),
                    exit_code: None,
                });
            }
        }
        events
    }

    fn workflow(&mut self, id: &str, item: &Value) -> Vec<AgentEvent> {
        let status = string(item, "status");
        let mut events = Vec::new();
        if self.announced.insert(id.into()) {
            let name = item["entryId"].as_str().unwrap_or("Workflow");
            events.push(AgentEvent::ToolCall {
                id: id.into(),
                call: ToolCall::Unknown {
                    name: format!("Workflow: {name}"),
                    input: None,
                },
            });
        }
        if let Some(usage) = self.item_usage(id, item) {
            events.push(usage);
        }
        if status == "inProgress" {
            self.running_subagents.insert(id.into());
        } else {
            self.running_subagents.remove(id);
            if self.finished.insert(id.into()) {
                events.push(AgentEvent::ToolResult {
                    id: id.into(),
                    is_error: status != "completed",
                    output: item["finalSummary"]
                        .as_str()
                        .or_else(|| item["failureReason"].as_str())
                        .map(|text| cap(text, 16384)),
                    diff: None,
                    preview_paths: Vec::new(),
                    image_payloads: Vec::new(),
                    exit_code: None,
                });
            }
        }
        events
    }
}

pub(super) fn terminal(params: &Value, interrupted: bool) -> (DoneStatus, Option<String>) {
    let reason = params["error"]["message"]
        .as_str()
        .or_else(|| params["reason"].as_str())
        .map(str::to_owned);
    match string(params, "terminal") {
        "completed" => (DoneStatus::Completed, None),
        "cancelled" if interrupted => (DoneStatus::Interrupted, None),
        "cancelled" => (
            DoneStatus::Interrupted,
            reason.filter(|r| !r.contains("cancelled")),
        ),
        other => (
            DoneStatus::Errored,
            Some(reason.unwrap_or_else(|| format!("Muse turn {other}"))),
        ),
    }
}

fn reasoning_text(item: &Value) -> String {
    match item["summary"].as_array() {
        Some(parts) if !parts.is_empty() => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => string(item, "text").into(),
    }
}

fn arguments(item: &Value) -> Option<Value> {
    match &item["args"] {
        Value::String(raw) => serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object),
        Value::Object(_) => Some(item["args"].clone()),
        _ => None,
    }
}

fn arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| args[*key].as_str())
}

fn strip_builtin_mcp_prefix(name: &str) -> Option<&str> {
    ["cielon__", "zeron__", "cielon_", "zeron_"]
        .into_iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .filter(|tool| !tool.is_empty())
}

fn tool_call(tool: &str, args: &Value) -> ToolCall {
    let path = || {
        arg(args, &["file_path", "path", "filePath"])
            .unwrap_or("")
            .to_string()
    };
    match tool {
        "bash" | "shell" | "exec_command" => ToolCall::Exec {
            command: arg(args, &["command", "cmd"]).unwrap_or("").into(),
        },
        "read" | "read_file" | "view" => ToolCall::ReadFile { path: path() },
        "write" | "write_file" | "create_file" => ToolCall::WriteFile {
            path: path(),
            content: arg(args, &["content", "text"]).map(str::to_owned),
        },
        "edit" | "edit_file" | "str_replace" | "replace" => ToolCall::EditFile {
            path: path(),
            old_string: arg(args, &["old_string", "old_str", "oldText"]).map(str::to_owned),
            new_string: arg(args, &["new_string", "new_str", "newText"]).map(str::to_owned),
        },
        "apply_patch" | "patch" => ToolCall::ApplyPatch {
            path: arg(args, &["path", "file_path"]).map(str::to_owned),
        },
        "grep" | "search" | "rg" => ToolCall::Search {
            pattern: arg(args, &["pattern", "query"]).unwrap_or("").into(),
            path: arg(args, &["path"]).map(str::to_owned),
        },
        "glob" | "find" | "list_files" => ToolCall::Glob {
            pattern: arg(args, &["pattern", "glob"]).unwrap_or("").into(),
        },
        "web_fetch" | "fetch" | "browse" => ToolCall::WebFetch {
            url: arg(args, &["url"]).unwrap_or("").into(),
            prompt: arg(args, &["prompt"]).map(str::to_owned),
        },
        "web_search" => ToolCall::WebSearch {
            query: arg(args, &["query"]).unwrap_or("").into(),
        },
        "write_todos" | "todo_write" => ToolCall::Todo {
            items: args["todos"]
                .as_array()
                .or_else(|| args["items"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|todo| {
                    let text = arg(todo, &["content", "text", "description"])?.trim();
                    (!text.is_empty())
                        .then(|| TodoItem::new(text, TodoStatus::parse(string(todo, "status"))))
                })
                .collect(),
        },
        name => {
            if let Some(tool) = strip_builtin_mcp_prefix(name) {
                ToolCall::Mcp {
                    server: "cielon".into(),
                    tool: tool.into(),
                    input: Some(args.clone()),
                }
            } else if let Some((server, tool)) = name
                .split_once("__")
                .filter(|(server, tool)| !server.is_empty() && !tool.is_empty())
            {
                ToolCall::Mcp {
                    server: server.into(),
                    tool: tool.into(),
                    input: Some(args.clone()),
                }
            } else {
                ToolCall::Unknown {
                    name: name.into(),
                    input: (!args.is_null()).then(|| args.clone()),
                }
            }
        }
    }
}

fn diff(tool: &str, args: &Value) -> Option<ToolDiff> {
    let path = arg(args, &["file_path", "path", "filePath"])?.to_string();
    match tool {
        "edit" | "edit_file" | "str_replace" | "replace" => Some(ToolDiff {
            path,
            old_text: arg(args, &["old_string", "old_str", "oldText"]).map(|s| cap(s, 65536)),
            new_text: cap(arg(args, &["new_string", "new_str", "newText"])?, 65536),
            start_line: None,
            truncated: false,
            total_additions: None,
            total_deletions: None,
        }),
        "write" | "write_file" | "create_file" => Some(ToolDiff {
            path,
            old_text: None,
            new_text: cap(arg(args, &["content", "text"])?, 65536),
            start_line: None,
            truncated: false,
            total_additions: None,
            total_deletions: None,
        }),
        _ => None,
    }
}

pub(super) fn string<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn cap(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.into();
    }
    let mut at = limit;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    format!("{}\n… [truncated]", &text[..at])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: &str, revision: i64, status: &str, extra: Value) -> Value {
        let mut item = json!({"itemId":id,"kind":kind,"revision":revision,"status":status});
        item.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        item
    }

    #[test]
    fn message_text_streams_once_across_deltas_and_full_resends() {
        let mut n = Normalizer::default();
        assert!(
            n.item(&item(
                "m",
                "agentMessage",
                1,
                "inProgress",
                json!({"text":""})
            ))
            .is_empty()
        );
        let events = n.delta(&json!({"itemId":"m","field":"text","delta":"Hel"}));
        assert!(matches!(&events[..], [AgentEvent::TextDelta { text }] if text == "Hel"));
        n.delta(&json!({"itemId":"m","field":"text","delta":"lo"}));
        let events = n.item(&item(
            "m",
            "agentMessage",
            2,
            "completed",
            json!({"text":"Hello!"}),
        ));
        assert!(matches!(&events[..], [AgentEvent::TextDelta { text }] if text == "!"));
        assert!(
            n.item(&item(
                "m",
                "agentMessage",
                1,
                "inProgress",
                json!({"text":"x"})
            ))
            .is_empty()
        );
        let events = n.item(&item(
            "m2",
            "agentMessage",
            1,
            "completed",
            json!({"text":"Next"}),
        ));
        assert!(matches!(&events[..], [AgentEvent::TextDelta { text }] if text == "\n\nNext"));
    }

    #[test]
    fn reasoning_summaries_stream_as_reasoning() {
        let mut n = Normalizer::default();
        n.item(&item("r", "reasoning", 1, "inProgress", json!({})));
        let a = n.delta(&json!({"itemId":"r","field":"summary.0","delta":"Plan"}));
        let b = n.delta(&json!({"itemId":"r","field":"summary.1","delta":"Then"}));
        assert!(matches!(&a[..], [AgentEvent::ReasoningDelta { text }] if text == "Plan"));
        assert!(matches!(&b[..], [AgentEvent::ReasoningDelta { text }] if text == "\n\nThen"));
        let done = n.item(&item(
            "r",
            "reasoning",
            2,
            "completed",
            json!({"summary":["Plan","Then"]}),
        ));
        assert!(done.is_empty());
    }

    #[test]
    fn tools_announce_once_and_end_with_their_output() {
        let mut n = Normalizer::default();
        let args = r#"{"command":"touch x","description":"marker"}"#;
        let started = n.item(&item(
            "t",
            "toolCall",
            1,
            "inProgress",
            json!({"tool":"bash","args":args}),
        ));
        assert!(
            matches!(&started[..], [AgentEvent::ToolCall { id, call: ToolCall::Exec { command } }]
            if id == "t" && command == "touch x")
        );
        let done = n.item(&item(
            "t",
            "toolCall",
            2,
            "completed",
            json!({"tool":"bash","args":args,"visibleOutput":"ok"}),
        ));
        assert!(
            matches!(&done[..], [AgentEvent::ToolResult { id, is_error: false, output: Some(o), .. }]
            if id == "t" && o == "ok")
        );
        let edit = r#"{"file_path":"a.rs","old_string":"a","new_string":"b"}"#;
        n.item(&item(
            "e",
            "toolCall",
            1,
            "inProgress",
            json!({"tool":"edit","args":edit}),
        ));
        let failed = n.item(&item(
            "e",
            "toolCall",
            2,
            "failed",
            json!({"tool":"edit","args":edit,"failureReason":"denied"}),
        ));
        assert!(
            matches!(&failed[..], [AgentEvent::ToolResult { is_error: true, output: Some(o), diff: None, .. }]
            if o == "denied")
        );
        n.item(&item(
            "e2",
            "toolCall",
            1,
            "inProgress",
            json!({"tool":"edit","args":edit}),
        ));
        let ok = n.item(&item(
            "e2",
            "toolCall",
            2,
            "completed",
            json!({"tool":"edit","args":edit}),
        ));
        assert!(
            matches!(&ok[..], [AgentEvent::ToolResult { diff: Some(d), .. }] if d.new_text == "b")
        );
    }

    #[test]
    fn subagents_are_spawn_chips_and_background_work() {
        let mut n = Normalizer::default();
        assert!(
            n.item(&item(
                "s",
                "toolCall",
                1,
                "inProgress",
                json!({"tool":"subagent_spawn"})
            ))
            .is_empty()
        );
        let started = n.item(&item(
            "a",
            "subagent",
            1,
            "inProgress",
            json!({"objective":"Reply with exactly: Hello","role":"hello agent"}),
        ));
        assert!(
            matches!(&started[..], [AgentEvent::ToolCall { call: ToolCall::Unknown { name, .. }, .. }]
            if name == "Agent: Reply with exactly: Hello")
        );
        assert!(n.running_subagents.contains("a"));
        n.reset();
        assert!(
            n.running_subagents.contains("a"),
            "a new turn keeps background work"
        );
        let done = n.item(&item(
            "a",
            "subagent",
            9,
            "completed",
            json!({"result":{"summary":"Hello"}}),
        ));
        assert!(
            done.iter().any(
                |e| matches!(e, AgentEvent::ToolResult { output: Some(o), .. } if o == "Hello")
            )
        );
        assert!(n.running_subagents.is_empty());
    }

    #[test]
    fn subagent_usage_emits_cumulative_deltas_once_with_session_or_item_model() {
        let mut n = Normalizer::default();
        n.model = Some("muse-spark-1.3-contributor".into());
        let rev4 = n.item(&item(
            "sub-1",
            "subagent",
            4,
            "inProgress",
            json!({
                "objective": "Count files",
                "usage": {
                    "inputTokens": 25642,
                    "outputTokens": 16,
                    "cacheReadTokens": 1000,
                    "cacheWriteTokens": 200
                }
            }),
        ));
        assert!(rev4.iter().any(|e| matches!(
            e,
            AgentEvent::Subagent { parent_tool_use_id, event }
                if parent_tool_use_id == "sub-1"
                    && matches!(
                        event.as_ref(),
                        AgentEvent::ApiUsage { model, usage }
                            if model == "muse-spark-1.3-contributor"
                                && usage.input == 24442
                                && usage.cache_read == 1000
                                && usage.cache_write == 200
                                && usage.output == 16
                    )
        )));
        // Identical cumulative usage on rev 5 emits no duplicate ApiUsage.
        let rev5 = n.item(&item(
            "sub-1",
            "subagent",
            5,
            "inProgress",
            json!({
                "objective": "Count files",
                "usage": {
                    "inputTokens": 25642,
                    "outputTokens": 16,
                    "cacheReadTokens": 1000,
                    "cacheWriteTokens": 200
                }
            }),
        ));
        assert!(!rev5.iter().any(|e| matches!(
            e,
            AgentEvent::Subagent { event, .. } if matches!(event.as_ref(), AgentEvent::ApiUsage { .. })
        )));
        // Further delta after reset still diffs cleanly against the previous snapshot.
        n.reset();
        let rev6 = n.item(&item(
            "sub-1",
            "subagent",
            6,
            "completed",
            json!({
                "modelId": "gpt-6.2-sol",
                "usage": {
                    "inputTokens": 26642,
                    "outputTokens": 26,
                    "cacheReadTokens": 1000,
                    "cacheWriteTokens": 200
                },
                "result": {"summary": "done"}
            }),
        ));
        assert!(rev6.iter().any(|e| matches!(
            e,
            AgentEvent::Subagent { event, .. }
                if matches!(
                    event.as_ref(),
                    AgentEvent::ApiUsage { model, usage }
                        if model == "gpt-6.2-sol" && usage.input == 1000 && usage.output == 10
                )
        )));

        // An empty `usage: {}` snapshot must NOT reset watermarks downward, and late `cost.usd`
        // must not double-count previously estimated cost.
        let mut late = Normalizer::default();
        late.model = Some("claude-sonnet-5".into());
        let first = late.item(&item(
            "sub-late",
            "subagent",
            1,
            "inProgress",
            json!({
                "objective": "Scan",
                "usage": {"inputTokens": 1000, "outputTokens": 100}
            }),
        ));
        let first_cost = first
            .iter()
            .find_map(|e| match e {
                AgentEvent::Subagent { event, .. } => match event.as_ref() {
                    AgentEvent::ApiUsage { usage, .. } => Some(usage.cost_nanos),
                    _ => None,
                },
                _ => None,
            })
            .expect("first estimated cost");
        assert_eq!(first_cost, 3_000_000);

        let empty = late.item(&item(
            "sub-late",
            "subagent",
            2,
            "inProgress",
            json!({"objective": "Scan", "usage": {}}),
        ));
        assert!(!empty.iter().any(|e| matches!(
            e,
            AgentEvent::Subagent { event, .. } if matches!(event.as_ref(), AgentEvent::ApiUsage { .. })
        )));

        let final_rev = late.item(&item(
            "sub-late",
            "subagent",
            3,
            "completed",
            json!({
                "objective": "Scan",
                "cost": {"usd": 0.0035},
                "usage": {"inputTokens": 1000, "outputTokens": 150},
                "result": {"summary": "ok"}
            }),
        ));
        let second = final_rev
            .iter()
            .find_map(|e| match e {
                AgentEvent::Subagent { event, .. } => match event.as_ref() {
                    AgentEvent::ApiUsage { usage, .. } => Some(*usage),
                    _ => None,
                },
                _ => None,
            })
            .expect("second delta");
        assert_eq!(second.input, 0);
        assert_eq!(second.output, 50);
        assert_eq!(second.cost_nanos, 500_000);
        assert_eq!(first_cost + second.cost_nanos, 3_500_000);
    }

    #[test]
    fn housekeeping_items_are_not_shown() {
        let mut n = Normalizer::default();
        for kind in ["userMessage", "reminderChild", "compaction"] {
            assert!(
                n.item(&item(kind, kind, 1, "completed", json!({"text":"x"})))
                    .is_empty()
            );
        }
    }

    #[test]
    fn terminals_map_to_done_statuses() {
        let t = |v: Value, i| terminal(&v, i);
        assert_eq!(
            t(json!({"terminal":"completed"}), false),
            (DoneStatus::Completed, None)
        );
        assert_eq!(
            t(
                json!({"terminal":"cancelled","reason":"cancelled during model step"}),
                true
            ),
            (DoneStatus::Interrupted, None)
        );
        assert_eq!(
            t(
                json!({"terminal":"failed","error":{"message":"usage limit reached"}}),
                false
            ),
            (DoneStatus::Errored, Some("usage limit reached".into()))
        );
    }

    #[test]
    fn tool_names_map_to_typed_calls() {
        assert!(
            matches!(tool_call("write_todos", &json!({"todos":[{"content":"a","status":"in_progress"}]})),
            ToolCall::Todo { items } if items.len() == 1 && items[0].status() == TodoStatus::InProgress)
        );
        assert!(matches!(tool_call("github__create_pr", &json!({})),
            ToolCall::Mcp { server, tool, .. } if server == "github" && tool == "create_pr"));
        assert!(matches!(tool_call("web_search", &json!({"query":"q"})),
            ToolCall::WebSearch { query } if query == "q"));
    }

    #[test]
    fn builtin_and_external_mcp_tool_names_normalize_cleanly() {
        let args = json!({"chat": "c1", "text": "hi"});
        for (raw, expected_tool) in [
            ("cielon_send_message", "send_message"),
            ("cielon__create_chat", "create_chat"),
            ("zeron_send_message", "send_message"),
            ("zeron__create_chat", "create_chat"),
        ] {
            assert_eq!(
                tool_call(raw, &args),
                ToolCall::Mcp {
                    server: "cielon".into(),
                    tool: expected_tool.into(),
                    input: Some(args.clone()),
                },
                "{raw}"
            );
        }
        assert_eq!(
            tool_call("other__tool", &args),
            ToolCall::Mcp {
                server: "other".into(),
                tool: "tool".into(),
                input: Some(args.clone()),
            }
        );
        for bare in ["cielon_", "cielon__", "zeron_", "zeron__"] {
            assert_eq!(
                tool_call(bare, &args),
                ToolCall::Unknown {
                    name: bare.into(),
                    input: Some(args.clone()),
                },
                "{bare}"
            );
        }
    }
}
