use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::Value;
use cielon_proto::AgentEvent;

use super::normalize::{ChildStream, Phase, collab_spawn_child, item_type, map_item};

const MAX_PENDING_BYTES: usize = 4 * 1024 * 1024;
const MAX_PENDING_USAGE_CHILDREN: usize = 64;
const MAX_PENDING_USAGE_PER_CHILD: usize = 64;

#[derive(Default)]
struct Pending {
    events: Vec<AgentEvent>,
    bytes: usize,
}

struct PendingUsage {
    params: Value,
    fallback_model: String,
    fallback_tier: crate::api_usage::ServiceTier,
}

struct PendingChildSpawn {
    grandchild: String,
    spawn_id: String,
    model: Option<String>,
    service_tier: Option<crate::api_usage::ServiceTier>,
}

#[derive(Default)]
struct ChildMeter {
    meter: super::normalize::UsageMeter,
    service_tier: Option<crate::api_usage::ServiceTier>,
}

pub(super) struct Subagents {
    root: String,
    spawns: HashMap<String, String>,
    pending: HashMap<String, Pending>,
    pending_usage: HashMap<String, Vec<PendingUsage>>,
    pending_spawns: HashMap<String, Vec<PendingChildSpawn>>,
    pending_bytes: usize,
    warned_overflow: bool,
    streams: HashMap<String, ChildStream>,
    meters: HashMap<String, ChildMeter>,
    emitted_spawns: HashSet<String>,
    resolved_spawns: HashSet<String>,
}

impl Subagents {
    pub(super) fn new(root: String) -> Self {
        Self {
            root,
            spawns: HashMap::new(),
            pending: HashMap::new(),
            pending_usage: HashMap::new(),
            pending_spawns: HashMap::new(),
            pending_bytes: 0,
            warned_overflow: false,
            streams: HashMap::new(),
            meters: HashMap::new(),
            emitted_spawns: HashSet::new(),
            resolved_spawns: HashSet::new(),
        }
    }

    pub(super) fn restore(&mut self, thread: &Value) {
        for item in thread
            .get("turns")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|turn| {
                turn.get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            })
        {
            if super::normalize::is_collab_spawn(item)
                || matches!(item_type(item), "subAgentActivity" | "sub_agent_activity")
            {
                self.parent_item(Phase::Completed, item);
            }
        }
    }

    pub(super) fn set_model(&mut self, child: &str, model: &str) {
        if child.is_empty() || child == self.root || model.is_empty() {
            return;
        }
        self.meters
            .entry(child.to_owned())
            .or_default()
            .meter
            .model = Some(model.to_owned());
    }

    pub(super) fn set_service_tier(&mut self, child: &str, tier: crate::api_usage::ServiceTier) {
        if child.is_empty() || child == self.root {
            return;
        }
        self.meters
            .entry(child.to_owned())
            .or_default()
            .service_tier = Some(tier);
    }

    pub(super) fn usage(
        &mut self,
        child: &str,
        params: &Value,
        fallback_model: &str,
        fallback_tier: crate::api_usage::ServiceTier,
    ) -> Option<AgentEvent> {
        if child.is_empty() || child == self.root {
            return None;
        }
        // Buffer early usage until the child binds to a spawn on our root
        // thread so unrelated server threads never bill this chat, while
        // early notifications from our own subagents aren't dropped.
        let Some(owner) = self.spawns.get(child).cloned() else {
            if self.pending_usage.len() < MAX_PENDING_USAGE_CHILDREN
                || self.pending_usage.contains_key(child)
            {
                let queue = self.pending_usage.entry(child.to_owned()).or_default();
                if queue.len() < MAX_PENDING_USAGE_PER_CHILD {
                    queue.push(PendingUsage {
                        params: params.clone(),
                        fallback_model: fallback_model.to_owned(),
                        fallback_tier,
                    });
                }
            }
            return None;
        };
        let entry = self.meters.entry(child.to_owned()).or_default();
        let tier = entry.service_tier.unwrap_or(fallback_tier);
        entry
            .meter
            .report_with_tier(params, fallback_model, tier)
            .map(|ev| tag(&owner, ev))
    }

    fn seed_child_meter(
        &mut self,
        child: &str,
        model: Option<&str>,
        tier: Option<crate::api_usage::ServiceTier>,
    ) {
        if let Some(model) = model.filter(|m| !m.is_empty()) {
            self.meters
                .entry(child.to_owned())
                .or_default()
                .meter
                .model
                .get_or_insert_with(|| model.to_owned());
        }
        if let Some(tier) = tier {
            self.meters
                .entry(child.to_owned())
                .or_default()
                .service_tier
                .get_or_insert(tier);
        }
    }

    pub(super) fn notification(
        &mut self,
        child: &str,
        method: &str,
        params: &Value,
    ) -> Vec<AgentEvent> {
        let mut drained = Vec::new();
        if matches!(method, "item/started" | "item/completed")
            && let Some(item) = params.get("item")
            && let Some(grandchild) = spawn_child(item)
            && grandchild != self.root
            && grandchild != child
        {
            let call = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .unwrap_or(grandchild)
                .to_owned();
            let model = item
                .get("model")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty())
                .map(str::to_owned);
            let tier = item
                .get("serviceTier")
                .or_else(|| item.get("service_tier"))
                .and_then(Value::as_str)
                .map(|t| crate::api_usage::ServiceTier::parse(Some(t)));
            if self.spawns.contains_key(child) {
                self.seed_child_meter(grandchild, model.as_deref(), tier);
                drained = self.bind(grandchild, &call);
            } else if self.pending_spawns.len() < MAX_PENDING_USAGE_CHILDREN
                || self.pending_spawns.contains_key(child)
            {
                let queue = self.pending_spawns.entry(child.to_owned()).or_default();
                if queue.len() < MAX_PENDING_USAGE_PER_CHILD {
                    queue.push(PendingChildSpawn {
                        grandchild: grandchild.to_owned(),
                        spawn_id: call,
                        model,
                        service_tier: tier,
                    });
                }
            }
        }
        let events = self
            .streams
            .entry(child.to_owned())
            .or_default()
            .map(child, method, params);
        let mut out = self.route(child, events);
        out.extend(drained);
        out
    }

    pub(super) fn parent_item(&mut self, phase: Phase, item: &Value) -> Vec<AgentEvent> {
        let activity = matches!(item_type(item), "subAgentActivity" | "sub_agent_activity");
        let child = if activity {
            let path = item.get("agentPath").and_then(Value::as_str).unwrap_or("");
            if matches!(path, "/" | "/root") {
                return Vec::new();
            }
            if !matches!(
                item.get("kind").and_then(Value::as_str),
                Some("started" | "spawned")
            ) {
                return Vec::new();
            }
            item.get("agentThreadId").and_then(Value::as_str)
        } else {
            collab_spawn_child(item)
        };
        if child == Some(self.root.as_str()) {
            return Vec::new();
        }
        let mut item = std::borrow::Cow::Borrowed(item);
        let mut buffered = Vec::new();
        if let Some(child) = child {
            let model = item.get("model").and_then(Value::as_str);
            let tier = item
                .get("serviceTier")
                .or_else(|| item.get("service_tier"))
                .and_then(Value::as_str)
                .map(|t| crate::api_usage::ServiceTier::parse(Some(t)));
            self.seed_child_meter(child, model, tier);
            let call = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            buffered = self.bind(child, &call);
            if let Some(owner) = self.spawns.get(child) {
                item.to_mut()["id"] = owner.clone().into();
            }
        }
        let mut events: Vec<_> = map_item(phase, &item)
            .into_iter()
            .filter(|event| match event {
                AgentEvent::ToolCall { id, call } if call.is_subagent_spawn() => {
                    self.emitted_spawns.insert(id.clone())
                }
                AgentEvent::ToolResult { id, .. } if self.emitted_spawns.contains(id) => {
                    self.resolved_spawns.insert(id.clone())
                }
                _ => true,
            })
            .collect();
        events.extend(buffered);
        events
    }

    pub(super) fn bind(&mut self, child: &str, spawn: &str) -> Vec<AgentEvent> {
        let mut queue = VecDeque::new();
        queue.push_back((child.to_owned(), spawn.to_owned()));
        let mut drained = Vec::new();
        while let Some((child, spawn)) = queue.pop_front() {
            if child.is_empty() || child == self.root || spawn.is_empty() {
                continue;
            }
            let owner = self
                .spawns
                .entry(child.clone())
                .or_insert_with(|| spawn)
                .clone();
            if let Some(pending) = self.pending.remove(&child) {
                self.pending_bytes -= pending.bytes;
                drained.extend(pending.events.into_iter().map(|e| tag(&owner, e)));
            }
            if let Some(pending_usage) = self.pending_usage.remove(&child) {
                let entry = self.meters.entry(child.clone()).or_default();
                for item in pending_usage {
                    let tier = entry.service_tier.unwrap_or(item.fallback_tier);
                    if let Some(ev) =
                        entry
                            .meter
                            .report_with_tier(&item.params, &item.fallback_model, tier)
                    {
                        drained.push(tag(&owner, ev));
                    }
                }
            }
            if let Some(nested) = self.pending_spawns.remove(&child) {
                for item in nested {
                    self.seed_child_meter(
                        &item.grandchild,
                        item.model.as_deref(),
                        item.service_tier,
                    );
                    queue.push_back((item.grandchild, item.spawn_id));
                }
            }
        }
        drained
    }

    pub(super) fn route(&mut self, child: &str, events: Vec<AgentEvent>) -> Vec<AgentEvent> {
        if child.is_empty() || child == self.root {
            return Vec::new();
        }
        if let Some(owner) = self.spawns.get(child) {
            return events.into_iter().map(|e| tag(owner, e)).collect();
        }
        for event in events {
            let bytes = serde_json::to_vec(&event).map_or(MAX_PENDING_BYTES, |v| v.len());
            if self.pending_bytes.saturating_add(bytes) > MAX_PENDING_BYTES {
                if !self.warned_overflow {
                    tracing::warn!("Codex unbound child backlog full; dropping excess events");
                    self.warned_overflow = true;
                }
                continue;
            }
            self.pending_bytes += bytes;
            let pending = self.pending.entry(child.to_owned()).or_default();
            pending.bytes += bytes;
            pending.events.push(event);
        }
        Vec::new()
    }
}

fn spawn_child(item: &Value) -> Option<&str> {
    if matches!(item_type(item), "subAgentActivity" | "sub_agent_activity") {
        let path = item.get("agentPath").and_then(Value::as_str).unwrap_or("");
        if matches!(path, "/" | "/root") {
            return None;
        }
        if !matches!(
            item.get("kind").and_then(Value::as_str),
            Some("started" | "spawned")
        ) {
            return None;
        }
        item.get("agentThreadId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
    } else {
        collab_spawn_child(item)
    }
}

fn tag(spawn: &str, event: AgentEvent) -> AgentEvent {
    AgentEvent::Subagent {
        parent_tool_use_id: spawn.to_owned(),
        event: Box::new(event),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> AgentEvent {
        AgentEvent::TextDelta { text: text.into() }
    }

    #[test]
    fn api_usage_meters_only_bound_children_and_uses_their_own_model() {
        let mut children = Subagents::new("root".into());
        let params = serde_json::json!({"tokenUsage":{
            "last":{"inputTokens":30, "outputTokens":5}, "total":{"totalTokens":35}
        }});
        children.parent_item(Phase::Completed, &serde_json::json!({
            "type":"subAgentActivity", "agentPath":"/root/helper", "agentThreadId":"child",
            "kind":"spawned", "id":"spawn", "model":"gpt-6.2-sol"
        }));
        assert_eq!(
            children.usage(
                "unknown",
                &params,
                "gpt-6.3-astra",
                crate::api_usage::ServiceTier::Standard
            ),
            None
        );
        assert!(matches!(
            children.usage(
                "child",
                &params,
                "gpt-6.3-astra",
                crate::api_usage::ServiceTier::Standard
            ),
            Some(AgentEvent::Subagent {
                parent_tool_use_id,
                event,
            }) if parent_tool_use_id == "spawn"
                && matches!(
                    event.as_ref(),
                    AgentEvent::ApiUsage { model, usage }
                        if model == "gpt-6.2-sol" && usage.cost_nanos == 110_000
                )
        ));
        assert_eq!(
            children.usage(
                "child",
                &params,
                "gpt-6.3-astra",
                crate::api_usage::ServiceTier::Standard
            ),
            None
        );
    }

    #[test]
    fn api_usage_falls_back_to_parent_model_and_tier_and_drains_early_usage_on_bind() {
        let mut children = Subagents::new("root".into());
        let first = serde_json::json!({"tokenUsage":{
            "last":{"inputTokens":100, "cachedInputTokens":50, "outputTokens":10},
            "total":{"totalTokens":110}
        }});
        // Early notification arrives before subAgentActivity binds the child thread.
        assert_eq!(
            children.usage(
                "child",
                &first,
                "gpt-6.3-astra",
                crate::api_usage::ServiceTier::Fast
            ),
            None
        );
        // Real Codex v0.146.1 subAgentActivity omits `"model"`.
        let drained = children.parent_item(
            Phase::Completed,
            &serde_json::json!({
                "type":"subAgentActivity",
                "agentPath":"/root/alpha",
                "agentThreadId":"child",
                "kind":"started",
                "id":"call_alpha"
            }),
        );
        let usage = drained
            .iter()
            .find_map(|ev| match ev {
                AgentEvent::Subagent {
                    parent_tool_use_id,
                    event,
                } if parent_tool_use_id == "call_alpha" => match event.as_ref() {
                    AgentEvent::ApiUsage { model, usage } => Some((model.as_str(), *usage)),
                    _ => None,
                },
                _ => None,
            })
            .expect("buffered child usage drained on bind");
        assert_eq!(usage.0, "gpt-6.3-astra");
        assert_eq!(usage.1.unpriced_tokens, 0);
        // Fast (2x) on gpt-6.3-astra: 50*16000 + 50*800 + 10*80000 = 1_640_000.
        assert_eq!(usage.1.cost_nanos, 1_640_000);

        // Child model reroute overrides parent fallback on subsequent updates.
        children.set_model("child", "gpt-6.2-sol");
        let second = serde_json::json!({"tokenUsage":{
            "last":{"inputTokens":30, "outputTokens":5},
            "total":{"totalTokens":145}
        }});
        assert!(matches!(
            children.usage(
                "child",
                &second,
                "gpt-6.3-astra",
                crate::api_usage::ServiceTier::Standard
            ),
            Some(AgentEvent::Subagent { event, .. })
                if matches!(
                    event.as_ref(),
                    AgentEvent::ApiUsage { model, usage }
                        if model == "gpt-6.2-sol" && usage.cost_nanos == 110_000
                )
        ));
    }

    #[test]
    fn binding_is_stable_and_children_are_independent() {
        let mut children = Subagents::new("root".into());
        children.bind("alpha", "spawn-alpha");
        children.bind("beta", "spawn-beta");
        children.bind("alpha", "later-activity");
        assert_eq!(
            children.route("alpha", vec![text("a")]),
            vec![tag("spawn-alpha", text("a"))]
        );
        assert_eq!(
            children.route("beta", vec![text("b")]),
            vec![tag("spawn-beta", text("b"))]
        );
    }

    #[test]
    fn early_content_waits_for_the_spawn_and_drains_once_in_order() {
        let mut children = Subagents::new("root".into());
        assert!(
            children
                .route("alpha", vec![text("first"), text("second")])
                .is_empty()
        );
        assert_eq!(
            children.bind("alpha", "spawn"),
            vec![tag("spawn", text("first")), tag("spawn", text("second"))]
        );
        assert!(children.bind("alpha", "spawn").is_empty());
        assert_eq!(children.pending_bytes, 0);
    }

    #[test]
    fn root_and_missing_ids_never_bind_or_buffer() {
        let mut children = Subagents::new("root".into());
        for child in ["root", ""] {
            assert!(children.bind(child, "spawn").is_empty());
            assert!(children.route(child, vec![text("noise")]).is_empty());
        }
        children.bind("alpha", "");
        assert!(children.spawns.is_empty());
        assert!(children.pending.is_empty());
    }

    #[test]
    fn unbound_backlog_is_bounded_without_affecting_known_children() {
        let mut children = Subagents::new("root".into());
        children.route("unknown", vec![text(&"x".repeat(MAX_PENDING_BYTES))]);
        assert!(children.pending.is_empty());
        children.bind("alpha", "spawn");
        assert_eq!(
            children.route("alpha", vec![text("ok")]),
            vec![tag("spawn", text("ok"))]
        );
    }

    #[test]
    fn parent_item_does_not_clobber_rerouted_child_model_or_service_tier() {
        use crate::api_usage::ServiceTier;

        let mut children = Subagents::new("root".into());
        let spawn_item = serde_json::json!({
            "type": "subAgentActivity",
            "agentPath": "/root/helper",
            "agentThreadId": "child",
            "kind": "spawned",
            "id": "spawn-1",
            "model": "gpt-6.3-astra",
            "serviceTier": "fast"
        });
        children.parent_item(Phase::Started, &spawn_item);

        // Server reroutes child model and resets serviceTier to null (Standard).
        children.set_model("child", "gpt-6.2-sol");
        children.set_service_tier("child", ServiceTier::parse(None));

        // Later Phase::Completed spawn item carries the original model/tier and must NOT overwrite.
        children.parent_item(Phase::Completed, &spawn_item);

        let params = serde_json::json!({"tokenUsage": {
            "last": {"inputTokens": 30, "outputTokens": 5},
            "total": {"totalTokens": 35}
        }});
        assert!(matches!(
            children.usage("child", &params, "gpt-6.3-astra", ServiceTier::Fast),
            Some(AgentEvent::Subagent { event, .. })
                if matches!(
                    event.as_ref(),
                    AgentEvent::ApiUsage { model, usage }
                        if model == "gpt-6.2-sol" && usage.cost_nanos == 110_000
                )
        ));
    }

    #[test]
    fn nested_depth_two_subagent_binds_and_meters_usage_and_events() {
        use crate::api_usage::ServiceTier;

        let mut children = Subagents::new("root".into());
        children.parent_item(
            Phase::Completed,
            &serde_json::json!({
                "type": "collabAgentToolCall",
                "tool": "spawnAgent",
                "id": "spawn-1",
                "status": "completed",
                "receiverThreadIds": ["child-1"]
            }),
        );

        // Early grandchild usage arrives before child-1 emits its spawn item.
        let early = serde_json::json!({"tokenUsage": {
            "last": {"inputTokens": 30, "outputTokens": 5},
            "total": {"totalTokens": 35}
        }});
        assert_eq!(
            children.usage("child-2", &early, "gpt-6.3-astra", ServiceTier::Standard),
            None
        );

        // child-1 spawns child-2 (depth 2).
        let spawn_events = children.notification(
            "child-1",
            "item/completed",
            &serde_json::json!({
                "threadId": "child-1",
                "item": {
                    "type": "collabAgentToolCall",
                    "tool": "spawnAgent",
                    "id": "spawn-2",
                    "status": "completed",
                    "receiverThreadIds": ["child-2"],
                    "model": "gpt-6.2-sol"
                }
            }),
        );
        assert!(spawn_events.iter().any(|ev| matches!(
            ev,
            AgentEvent::Subagent { parent_tool_use_id, event }
                if parent_tool_use_id == "spawn-2"
                    && matches!(
                        event.as_ref(),
                        AgentEvent::ApiUsage { model, usage }
                            if model == "gpt-6.2-sol" && usage.cost_nanos == 110_000
                    )
        )));

        // Subsequent grandchild text and usage are routed and metered under spawn-2.
        let text_events = children.notification(
            "child-2",
            "item/agentMessage/delta",
            &serde_json::json!({
                "threadId": "child-2",
                "itemId": "msg-2",
                "delta": "from grandchild"
            }),
        );
        assert_eq!(text_events, vec![tag("spawn-2", text("from grandchild"))]);

        let next = serde_json::json!({"tokenUsage": {
            "last": {"inputTokens": 10, "outputTokens": 2},
            "total": {"totalTokens": 47}
        }});
        assert!(matches!(
            children.usage("child-2", &next, "gpt-6.3-astra", ServiceTier::Standard),
            Some(AgentEvent::Subagent { parent_tool_use_id, event })
                if parent_tool_use_id == "spawn-2"
                    && matches!(
                        event.as_ref(),
                        AgentEvent::ApiUsage { model, usage }
                            if model == "gpt-6.2-sol" && usage.input == 10 && usage.output == 2
                    )
        ));
    }

    #[test]
    fn out_of_order_nested_subagent_waits_for_parent_binding_and_ignores_unrelated_threads() {
        use crate::api_usage::ServiceTier;

        let mut children = Subagents::new("root".into());
        let usage = serde_json::json!({"tokenUsage": {
            "last": {"inputTokens": 30, "outputTokens": 5},
            "total": {"totalTokens": 35}
        }});

        // Unrelated thread spawns a grandchild: must NEVER bind or bill.
        children.notification(
            "foreign-child",
            "item/completed",
            &serde_json::json!({
                "threadId": "foreign-child",
                "item": {
                    "type": "subAgentActivity",
                    "agentPath": "/other/child/grand",
                    "agentThreadId": "foreign-grand",
                    "kind": "spawned",
                    "id": "foreign-spawn"
                }
            }),
        );
        assert_eq!(
            children.usage("foreign-grand", &usage, "gpt-6.2-sol", ServiceTier::Standard),
            None
        );

        // Our child spawns our grandchild BEFORE root binds our child.
        children.notification(
            "child-b",
            "item/completed",
            &serde_json::json!({
                "threadId": "child-b",
                "item": {
                    "type": "collabAgentToolCall",
                    "tool": "spawnAgent",
                    "id": "spawn-b2",
                    "status": "completed",
                    "receiverThreadIds": ["grand-b"],
                    "model": "gpt-6.2-sol"
                }
            }),
        );
        assert_eq!(
            children.usage("grand-b", &usage, "gpt-6.3-astra", ServiceTier::Standard),
            None
        );

        // Once root binds child-b, grand-b cascades to bound and drains its buffered usage.
        let drained = children.parent_item(
            Phase::Completed,
            &serde_json::json!({
                "type": "collabAgentToolCall",
                "tool": "spawnAgent",
                "id": "spawn-b1",
                "status": "completed",
                "receiverThreadIds": ["child-b"]
            }),
        );
        assert!(drained.iter().any(|ev| matches!(
            ev,
            AgentEvent::Subagent { parent_tool_use_id, event }
                if parent_tool_use_id == "spawn-b2"
                    && matches!(
                        event.as_ref(),
                        AgentEvent::ApiUsage { model, usage }
                            if model == "gpt-6.2-sol" && usage.cost_nanos == 110_000
                    )
        )));
    }
}
