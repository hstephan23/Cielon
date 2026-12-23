use std::collections::HashMap;

use serde_json::Value;
use cielon_proto::{AgentEvent, ApiUsage};

pub(super) fn context_usage_from_update(update: &Value) -> Option<AgentEvent> {
    let tokens = update.get("used").and_then(Value::as_u64);
    let window = ["max", "limit", "size", "contextWindow", "context_window"]
        .iter()
        .find_map(|key| update.get(*key).and_then(Value::as_u64))
        .filter(|n| *n > 0);
    (tokens.is_some() || window.is_some()).then_some(AgentEvent::ContextUsage { tokens, window })
}

pub(super) fn supports_quota(init: &Value) -> bool {
    init.pointer("/agentCapabilities/quota")
        .is_some_and(|v| !v.is_null())
}

pub(super) fn antigravity_tier_label(session_response: &Value) -> Option<String> {
    let tier = session_response.pointer("/_meta/antigravity/tier")?;
    if tier
        .get("id")
        .and_then(Value::as_str)
        .is_some_and(|id| id.eq_ignore_ascii_case("free-tier"))
    {
        return None;
    }
    tier.get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// Formats an ACP `-32003` (`Quota exceeded`) protocol error into a concise
/// user-facing message that surfaces `data.resetsAt` instead of raw JSON.
pub(super) fn format_quota_exceeded_error(message: &str) -> Option<String> {
    let marker = "(code -32003)";
    let idx = message.find(marker)?;
    let prefix = message[..idx].trim_end();
    let after = message[idx + marker.len()..].trim();
    let data = after
        .strip_prefix(':')
        .map(str::trim)
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let resets_at = data
        .as_ref()
        .and_then(|d| d.get("resetsAt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let clean_prefix = prefix
        .strip_prefix("session/prompt:")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if prefix.is_empty() {
            "Quota limit reached"
        } else {
            prefix
        });
    Some(match resets_at {
        Some(resets) => format!("{clean_prefix} (resets {resets})"),
        None => clean_prefix.to_owned(),
    })
}

fn non_empty_str<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| value.get(*k))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn usd_cost_nanos(cost: &Value) -> Option<u64> {
    let currency = cost
        .get("currency")
        .and_then(Value::as_str)
        .map(str::trim);
    if currency.is_some_and(|c| !c.eq_ignore_ascii_case("USD")) {
        return None;
    }
    let amount = cost.get("amount").or_else(|| cost.get("usd")).unwrap_or(cost);
    let nanos = crate::api_usage::nanos(amount);
    (nanos > 0).then_some(nanos)
}

#[derive(Clone, Copy, Debug)]
struct ParsedUsage {
    api: ApiUsage,
    raw_in: u64,
    total_output: u64,
    has_rich: bool,
}

/// Parses a `Usage` object into disjoint `ApiUsage` buckets.
/// When `spec_inclusive` is true (standard ACP `token_usage` / `cumulativeUsage`),
/// `inputTokens` includes cached tokens and `outputTokens` includes `thoughtTokens`,
/// with a defensive check for disjoint `inputTokens` when `totalTokens` proves it.
fn parse_raw_usage(usage: &Value, spec_inclusive: bool) -> Option<ParsedUsage> {
    if !usage.is_object() {
        return None;
    }
    let count = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| usage.get(*k))
            .and_then(Value::as_u64)
    };
    let input = count(&[
        "inputTokens",
        "input_tokens",
        "promptTokens",
        "prompt_tokens",
        "promptTokenCount",
        "prompt_token_count",
    ]);
    let output = count(&[
        "outputTokens",
        "output_tokens",
        "completionTokens",
        "completion_tokens",
        "candidatesTokenCount",
        "candidates_token_count",
    ]);
    let cache_read = count(&[
        "cachedReadTokens",
        "cacheReadTokens",
        "cache_read_input_tokens",
        "cache_read_tokens",
        "cachedInputTokens",
        "cached_input_tokens",
        "cachedTokens",
        "cached_tokens",
        "cachedContentTokenCount",
        "cached_prompt_tokens",
    ]);
    let cache_write = count(&[
        "cachedWriteTokens",
        "cacheWriteTokens",
        "cache_creation_input_tokens",
        "cache_write_tokens",
        "cacheCreationInputTokens",
    ]);
    let acp_thoughts = count(&["thoughtTokens"]);
    let gemini_thoughts = count(&["thoughtsTokenCount", "thoughts_token_count"]);
    let thoughts = acp_thoughts.or(gemini_thoughts);
    let total_tokens = count(&[
        "totalTokens",
        "total_tokens",
        "totalTokenCount",
        "total_token_count",
    ]);
    let cost_nanos = ["costUsd", "costUSD", "cost_usd"]
        .iter()
        .find_map(|k| usage.get(*k))
        .map(crate::api_usage::nanos)
        .filter(|&n| n > 0)
        .or_else(|| usage.get("cost").and_then(usd_cost_nanos))
        .unwrap_or(0);
    let has_rich =
        cache_read.is_some() || cache_write.is_some() || thoughts.is_some() || cost_nanos > 0;
    let read = cache_read.unwrap_or(0);
    let write = cache_write.unwrap_or(0);
    let cached = read.saturating_add(write);
    let raw_thoughts = thoughts.unwrap_or(0);

    // ACP Token Usage RFD: `totalTokens` is the only required field; `inputTokens`
    // and `outputTokens` are optional. Derive missing buckets cleanly when `totalTokens`
    // is provided without full splits.
    let (raw_in, raw_out) = match (input, output, total_tokens.filter(|&t| t > 0)) {
        (None, None, Some(t)) => {
            let out = raw_thoughts.min(t);
            let inp = t.saturating_sub(out);
            (inp, out)
        }
        (Some(inp), None, Some(t)) => {
            let prompt_total = if spec_inclusive {
                inp.max(cached)
            } else if cached > inp {
                inp.saturating_add(cached)
            } else {
                inp
            };
            let derived_out = t.saturating_sub(prompt_total).max(raw_thoughts);
            (inp, derived_out)
        }
        (None, Some(out), Some(t)) => {
            let inp = t.saturating_sub(out);
            (inp, out)
        }
        _ => (input.unwrap_or(0), output.unwrap_or(0)),
    };

    if raw_in == 0 && raw_out == 0 && raw_thoughts == 0 && cached == 0 {
        return None;
    }

    let (uncached, total_output) = if spec_inclusive {
        // ACP v1.39+ Usage spec: inputTokens includes cachedReadTokens + cachedWriteTokens;
        // outputTokens includes thoughtTokens; totalTokens == inputTokens + outputTokens.
        // Still guard against a provider sending disjoint inputTokens when totalTokens proves it.
        let disjoint_proven = total_tokens
            .filter(|&t| t > 0)
            .is_some_and(|t| cached > 0 && raw_in.saturating_add(cached).saturating_add(raw_out) == t && raw_in.saturating_add(raw_out) != t);
        let uncached = if disjoint_proven {
            raw_in
        } else {
            raw_in.saturating_sub(cached)
        };
        let out = if raw_out == 0 && raw_thoughts > 0 {
            raw_thoughts
        } else {
            raw_out
        };
        (uncached, out)
    } else {
        // Resolve whether `inputTokens` already includes cached tokens (OpenAI/Gemini
        // raw style) vs is disjoint (Antigravity ACP / Anthropic style), and whether
        // `outputTokens` already includes `thoughtTokens` (ACP style) vs excludes it
        // (raw Gemini `candidatesTokenCount` + `thoughtsTokenCount`).
        match total_tokens.filter(|&t| t > 0) {
            Some(t) => {
                let inclusive_in_out = raw_in.saturating_add(raw_out);
                let disjoint_in_out = raw_in.saturating_add(cached).saturating_add(raw_out);
                let inclusive_in_out_thoughts = inclusive_in_out.saturating_add(raw_thoughts);
                let disjoint_in_out_thoughts = disjoint_in_out.saturating_add(raw_thoughts);
                let tie_prefers_gemini_thoughts =
                    gemini_thoughts.is_some() && raw_thoughts > 0 && raw_thoughts == cached;
                if cached <= raw_in && inclusive_in_out == t {
                    (raw_in - cached, raw_out)
                } else if cached > 0 && disjoint_in_out == t && !tie_prefers_gemini_thoughts {
                    (raw_in, raw_out)
                } else if cached <= raw_in && raw_thoughts > 0 && inclusive_in_out_thoughts == t {
                    (raw_in - cached, raw_out.saturating_add(raw_thoughts))
                } else if cached > 0 && raw_thoughts > 0 && disjoint_in_out_thoughts == t {
                    (raw_in, raw_out.saturating_add(raw_thoughts))
                } else {
                    let disjoint = cached > raw_in || inclusive_in_out_thoughts < t;
                    let uncached = if disjoint { raw_in } else { raw_in - cached };
                    let prompt_total = if disjoint {
                        raw_in.saturating_add(cached)
                    } else {
                        raw_in
                    };
                    let out = if prompt_total.saturating_add(raw_out) >= t {
                        raw_out
                    } else {
                        raw_out
                            .saturating_add(raw_thoughts)
                            .min(t.saturating_sub(prompt_total))
                    };
                    (uncached, out)
                }
            }
            None => {
                let uncached = if cached <= raw_in {
                    raw_in - cached
                } else {
                    raw_in
                };
                let out = if gemini_thoughts.is_some() || raw_thoughts > raw_out {
                    raw_out.saturating_add(raw_thoughts)
                } else {
                    raw_out
                };
                (uncached, out)
            }
        }
    };

    Some(ParsedUsage {
        api: ApiUsage {
            input: uncached,
            cache_read: read,
            cache_write: write,
            output: total_output,
            cost_nanos,
            ..Default::default()
        },
        raw_in,
        total_output,
        has_rich,
    })
}

pub(super) fn usage_from_object(
    usage: &Value,
    fallback_model: Option<&str>,
    always_api: bool,
) -> Option<AgentEvent> {
    let parsed = parse_raw_usage(usage, false)?;
    let explicit_model = non_empty_str(usage, &["model", "modelId", "model_id"]);
    let model = explicit_model.or_else(|| fallback_model.map(str::trim).filter(|m| !m.is_empty()));
    if always_api || parsed.has_rich || explicit_model.is_some() {
        return crate::api_usage::event(model.unwrap_or_default(), parsed.api);
    }
    Some(AgentEvent::Usage {
        input_tokens: parsed.raw_in,
        output_tokens: parsed.total_output,
    })
}

pub(super) fn usage_events_from_value(resp: &Value, active_model: Option<&str>) -> Vec<AgentEvent> {
    let Some(usage) = resp.get("usage").or_else(|| resp.get("_meta")) else {
        return Vec::new();
    };
    let count = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| usage.get(*k))
            .and_then(Value::as_u64)
    };
    let input = count(&["inputTokens", "input_tokens"]);
    let output = count(&["outputTokens", "output_tokens"]);
    let mut events = Vec::new();
    let resp_model = non_empty_str(resp, &["model", "modelId", "model_id"]).or(active_model);
    if let Some(ev @ AgentEvent::ApiUsage { .. }) = usage_from_object(usage, resp_model, false) {
        events.push(ev);
    }
    if input.is_some() || output.is_some() {
        events.push(AgentEvent::Usage {
            input_tokens: input.unwrap_or(0),
            output_tokens: output.unwrap_or(0),
        });
    } else if events.is_empty()
        && let Some(parsed) = parse_raw_usage(usage, false)
    {
        if let Some(ev) = crate::api_usage::event(resp_model.unwrap_or_default(), parsed.api) {
            events.push(ev);
        }
        events.push(AgentEvent::Usage {
            input_tokens: parsed.api.input.saturating_add(parsed.api.cache_read).saturating_add(parsed.api.cache_write),
            output_tokens: parsed.api.output,
        });
    }
    events
}

fn emit_api_and_legacy(model: &str, raw: ApiUsage) -> Vec<AgentEvent> {
    if raw.tokens() == 0 {
        return Vec::new();
    }
    let mut events = Vec::with_capacity(2);
    if let Some(ev) = crate::api_usage::event(model, raw) {
        events.push(ev);
    }
    events.push(AgentEvent::Usage {
        input_tokens: raw
            .input
            .saturating_add(raw.cache_read)
            .saturating_add(raw.cache_write),
        output_tokens: raw.output,
    });
    events
}

fn usage_regressed(now: ApiUsage, prev: ApiUsage) -> bool {
    now.tokens() < prev.tokens()
        || now.input < prev.input
        || now.cache_read < prev.cache_read
        || now.cache_write < prev.cache_write
        || now.output < prev.output
}

fn monotonic_delta(now: ApiUsage, prev: Option<ApiUsage>) -> ApiUsage {
    match prev {
        Some(prev) if !usage_regressed(now, prev) => crate::api_usage::delta(now, prev),
        _ => now,
    }
}

/// Per-session ACP usage state machine that deduplicates across:
/// 1. Standard ACP `token_usage` per-model-call updates (highest priority)
/// 2. Antigravity `usage_update._meta.antigravity.turnUsage` per-step turn running totals
/// 3. Legacy `PromptResponse.usage` turn-end summaries
/// 4. ACP `usage_update.cumulativeUsage` (and optional USD `cost`) session running totals
#[derive(Default)]
pub(super) struct AcpUsageTracker {
    saw_token_usage: bool,
    turn_meta_high_water: ApiUsage,
    turn_saw_meta_usage: bool,
    turn_saw_cumulative_usage: bool,
    cumulative_total: Option<ApiUsage>,
    cumulative_by_model: HashMap<String, ApiUsage>,
    cumulative_cost_usd_nanos: Option<u64>,
}

impl AcpUsageTracker {
    pub(super) fn begin_turn(&mut self) {
        self.turn_meta_high_water = ApiUsage::default();
        self.turn_saw_meta_usage = false;
        self.turn_saw_cumulative_usage = false;
    }

    /// Seeds baselines from a `usage_update` received during `session/new`,
    /// `session/load`, `session/resume`, or initial config selection so restored
    /// historical totals are not billed as new usage. Returns any `ContextUsage`.
    pub(super) fn observe_setup_usage_update(&mut self, update: &Value) -> Option<AgentEvent> {
        if let Some(cost_nanos) = update.get("cost").and_then(usd_cost_nanos) {
            self.cumulative_cost_usd_nanos = Some(cost_nanos);
        }
        if let Some(cum) = update.get("cumulativeUsage").filter(|v| v.is_object()) {
            self.seed_cumulative(cum);
        }
        context_usage_from_update(update)
    }

    fn seed_cumulative(&mut self, cum: &Value) {
        if let Some(parsed) = parse_raw_usage(cum, true) {
            self.cumulative_total = Some(parsed.api);
        }
        if let Some(models) = cum.get("models").and_then(Value::as_array) {
            self.cumulative_by_model.clear();
            for entry in models {
                let Some(model) = non_empty_str(entry, &["model", "modelId", "model_id"]) else {
                    continue;
                };
                if let Some(usage) = entry.get("usage").and_then(|u| parse_raw_usage(u, true)) {
                    self.cumulative_by_model
                        .insert(model.to_owned(), usage.api);
                }
            }
        }
    }

    /// Handles `sessionUpdate: "token_usage"` (ACP v1.39+ per-model-call update).
    pub(super) fn observe_token_usage(
        &mut self,
        update: &Value,
        active_model: Option<&str>,
    ) -> Vec<AgentEvent> {
        let Some(usage_obj) = update.get("usage") else {
            return Vec::new();
        };
        let Some(parsed) = parse_raw_usage(usage_obj, true) else {
            return Vec::new();
        };
        self.saw_token_usage = true;
        let model = non_empty_str(update, &["model", "modelId", "model_id"])
            .or_else(|| non_empty_str(usage_obj, &["model", "modelId", "model_id"]))
            .or(active_model)
            .unwrap_or_default();
        emit_api_and_legacy(model, parsed.api)
    }

    /// Handles billing fields on `sessionUpdate: "usage_update"` during active
    /// execution (`_meta.antigravity.turnUsage`, `cumulativeUsage`, `cost`).
    /// Context occupancy (`used`/`size`) is emitted separately by `normalize::map_update_with_kinds`.
    pub(super) fn observe_usage_update(
        &mut self,
        update: &Value,
        active_model: Option<&str>,
    ) -> Vec<AgentEvent> {
        let cost_delta_nanos = match update.get("cost") {
            Some(Value::Null) => {
                self.cumulative_cost_usd_nanos = None;
                0
            }
            Some(cost) => match usd_cost_nanos(cost) {
                Some(now) => {
                    let delta = match self.cumulative_cost_usd_nanos {
                        Some(prev) if now >= prev => now - prev,
                        Some(_) => now,
                        None => now,
                    };
                    self.cumulative_cost_usd_nanos = Some(now);
                    delta
                }
                None => 0,
            },
            None => 0,
        };

        // Priority 2: Antigravity `_meta.antigravity.turnUsage` (cumulative per turn).
        if !self.saw_token_usage
            && let Some(turn_usage) = update.pointer("/_meta/antigravity/turnUsage")
            && let Some(parsed) = parse_raw_usage(turn_usage, false)
        {
            if let Some(cum) = update.get("cumulativeUsage").filter(|v| v.is_object()) {
                self.seed_cumulative(cum);
            }
            let delta = if !self.turn_saw_meta_usage {
                parsed.api
            } else if usage_regressed(parsed.api, self.turn_meta_high_water) {
                // New turn started without explicit reset.
                parsed.api
            } else {
                crate::api_usage::delta(parsed.api, self.turn_meta_high_water)
            };
            self.turn_meta_high_water = parsed.api;
            self.turn_saw_meta_usage = true;
            let model = non_empty_str(turn_usage, &["model", "modelId", "model_id"])
                .or(active_model)
                .unwrap_or_default();
            return emit_api_and_legacy(model, delta);
        }

        // Priority 4: ACP `usage_update.cumulativeUsage` fallback when neither
        // `token_usage` nor `turnUsage` is driving billing.
        match update.get("cumulativeUsage") {
            Some(Value::Null) => {
                self.cumulative_total = None;
                self.cumulative_by_model.clear();
                return Vec::new();
            }
            Some(cum) if cum.is_object() => {
                if self.saw_token_usage || self.turn_saw_meta_usage {
                    self.seed_cumulative(cum);
                    return Vec::new();
                }
                let mut events = Vec::new();
                let models = cum
                    .get("models")
                    .and_then(Value::as_array)
                    .filter(|arr| !arr.is_empty());
                if let Some(models) = models {
                    let single_model = models.len() == 1;
                    let mut next_by_model = HashMap::with_capacity(models.len());
                    for entry in models {
                        let Some(model) = non_empty_str(entry, &["model", "modelId", "model_id"])
                        else {
                            continue;
                        };
                        let Some(parsed) =
                            entry.get("usage").and_then(|u| parse_raw_usage(u, true))
                        else {
                            continue;
                        };
                        let mut delta = monotonic_delta(
                            parsed.api,
                            self.cumulative_by_model.get(model).copied(),
                        );
                        if single_model && delta.cost_nanos == 0 && cost_delta_nanos > 0 {
                            delta.cost_nanos = cost_delta_nanos;
                        }
                        next_by_model.insert(model.to_owned(), parsed.api);
                        if delta.tokens() > 0 {
                            self.turn_saw_cumulative_usage = true;
                            events.extend(emit_api_and_legacy(model, delta));
                        }
                    }
                    self.cumulative_by_model = next_by_model;
                    if let Some(parsed) = parse_raw_usage(cum, true) {
                        self.cumulative_total = Some(parsed.api);
                    }
                    return events;
                }
                if let Some(parsed) = parse_raw_usage(cum, true) {
                    let mut delta = monotonic_delta(parsed.api, self.cumulative_total);
                    if delta.cost_nanos == 0 && cost_delta_nanos > 0 {
                        delta.cost_nanos = cost_delta_nanos;
                    }
                    self.cumulative_total = Some(parsed.api);
                    if delta.tokens() > 0 {
                        self.turn_saw_cumulative_usage = true;
                        events.extend(emit_api_and_legacy(
                            active_model.unwrap_or_default(),
                            delta,
                        ));
                    }
                }
                return events;
            }
            _ => {}
        }

        Vec::new()
    }

    /// Reconciles turn-end `PromptResponse.usage` / `_meta` without double-counting
    /// tokens already reported via `token_usage`, `turnUsage`, or `cumulativeUsage`.
    pub(super) fn reconcile_prompt_response(
        &mut self,
        resp: &Value,
        active_model: Option<&str>,
    ) -> Vec<AgentEvent> {
        if self.saw_token_usage || self.turn_saw_cumulative_usage {
            return Vec::new();
        }
        if self.turn_saw_meta_usage {
            let Some(usage) = resp.get("usage").or_else(|| resp.get("_meta")) else {
                return Vec::new();
            };
            let Some(parsed) = parse_raw_usage(usage, false) else {
                return Vec::new();
            };
            let delta = if usage_regressed(parsed.api, self.turn_meta_high_water) {
                ApiUsage::default()
            } else {
                crate::api_usage::delta(parsed.api, self.turn_meta_high_water)
            };
            self.turn_meta_high_water = parsed.api;
            let model = non_empty_str(resp, &["model", "modelId", "model_id"])
                .or_else(|| non_empty_str(usage, &["model", "modelId", "model_id"]))
                .or(active_model)
                .unwrap_or_default();
            return emit_api_and_legacy(model, delta);
        }
        usage_events_from_value(resp, active_model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn token_usage_uses_inclusive_semantics_and_suppresses_prompt_response_double_count() {
        let mut tracker = AcpUsageTracker::default();
        let events = tracker.observe_token_usage(
            &json!({
                "sessionUpdate": "token_usage",
                "model": "claude-opus-5-6",
                "usage": {
                    "totalTokens": 21000,
                    "inputTokens": 18000,
                    "outputTokens": 3000,
                    "cachedReadTokens": 12000,
                    "cachedWriteTokens": 1000,
                    "thoughtTokens": 500
                }
            }),
            Some("fallback-model"),
        );
        assert_eq!(events.len(), 2);
        assert!(matches!(
            &events[0],
            AgentEvent::ApiUsage { model, usage }
                if model == "claude-opus-5-6"
                    && usage.input == 5000
                    && usage.cache_read == 12000
                    && usage.cache_write == 1000
                    && usage.output == 3000
                    && usage.tokens() == 21000
        ));
        assert!(matches!(
            &events[1],
            AgentEvent::Usage {
                input_tokens: 18000,
                output_tokens: 3000
            }
        ));

        // Subsequent usage_update with cumulativeUsage + PromptResponse.usage must NOT double-count.
        assert!(
            tracker
                .observe_usage_update(
                    &json!({
                        "sessionUpdate": "usage_update",
                        "used": 21000,
                        "size": 200000,
                        "cost": { "amount": 0.12, "currency": "USD" },
                        "cumulativeUsage": {
                            "totalTokens": 21000,
                            "inputTokens": 18000,
                            "outputTokens": 3000,
                            "cachedReadTokens": 12000,
                            "cachedWriteTokens": 1000
                        }
                    }),
                    Some("claude-opus-5-6"),
                )
                .is_empty()
        );
        assert!(
            tracker
                .reconcile_prompt_response(
                    &json!({
                        "stopReason": "end_turn",
                        "usage": {
                            "totalTokens": 21000,
                            "inputTokens": 18000,
                            "outputTokens": 3000
                        }
                    }),
                    Some("claude-opus-5-6"),
                )
                .is_empty()
        );
    }

    #[test]
    fn token_usage_handles_total_tokens_only_payload() {
        let mut tracker = AcpUsageTracker::default();
        let events = tracker.observe_token_usage(
            &json!({
                "sessionUpdate": "token_usage",
                "usage": { "totalTokens": 4200 }
            }),
            Some("gemini-4-neon"),
        );
        assert_eq!(events.len(), 2);
        assert!(matches!(
            &events[0],
            AgentEvent::ApiUsage { model, usage }
                if model == "gemini-4-neon" && usage.tokens() == 4200 && usage.input == 4200
        ));
    }

    #[test]
    fn antigravity_turn_usage_emits_per_step_deltas_and_reconciles_prompt_response() {
        let mut tracker = AcpUsageTracker::default();
        // Step 1 of turn 1 (live agy acp 1.6.2 shape: disjoint inputTokens + cachedReadTokens).
        let step1 = tracker.observe_usage_update(
            &json!({
                "sessionUpdate": "usage_update",
                "used": 12432,
                "size": 1048576,
                "_meta": {
                    "antigravity": {
                        "turnUsage": {
                            "inputTokens": 12195,
                            "outputTokens": 237,
                            "cachedReadTokens": 0,
                            "cachedWriteTokens": 0,
                            "thoughtTokens": 158,
                            "totalTokens": 12432
                        }
                    }
                }
            }),
            Some("gemini-4-neon"),
        );
        assert!(matches!(
            step1.first(),
            Some(AgentEvent::ApiUsage { model, usage })
                if model == "gemini-4-neon"
                    && usage.input == 12195
                    && usage.cache_read == 0
                    && usage.output == 237
        ));

        // Step 2 of turn 1 (cumulative for the turn).
        let step2 = tracker.observe_usage_update(
            &json!({
                "sessionUpdate": "usage_update",
                "used": 12501,
                "size": 1048576,
                "_meta": {
                    "antigravity": {
                        "turnUsage": {
                            "inputTokens": 14670,
                            "outputTokens": 274,
                            "cachedReadTokens": 9989,
                            "cachedWriteTokens": 0,
                            "thoughtTokens": 192,
                            "totalTokens": 24933
                        }
                    }
                }
            }),
            Some("gemini-4-neon"),
        );
        assert!(matches!(
            step2.first(),
            Some(AgentEvent::ApiUsage { usage, .. })
                if usage.input == 2475 && usage.cache_read == 9989 && usage.output == 37
        ));

        // Turn-end PromptResponse repeats exact turn total -> zero extra events.
        let tail = tracker.reconcile_prompt_response(
            &json!({
                "stopReason": "end_turn",
                "usage": {
                    "inputTokens": 14670,
                    "outputTokens": 274,
                    "cachedReadTokens": 9989,
                    "cachedWriteTokens": 0,
                    "thoughtTokens": 192,
                    "totalTokens": 24933
                }
            }),
            Some("gemini-4-neon"),
        );
        assert!(tail.is_empty(), "expected no double-count, got {tail:?}");

        // Next turn starts fresh.
        tracker.begin_turn();
        let turn2 = tracker.observe_usage_update(
            &json!({
                "sessionUpdate": "usage_update",
                "used": 12300,
                "size": 1048576,
                "_meta": {
                    "antigravity": {
                        "turnUsage": {
                            "inputTokens": 12281,
                            "outputTokens": 19,
                            "cachedReadTokens": 0,
                            "cachedWriteTokens": 0,
                            "thoughtTokens": 17,
                            "totalTokens": 12300
                        }
                    }
                }
            }),
            Some("gemini-4-neon"),
        );
        assert!(matches!(
            turn2.first(),
            Some(AgentEvent::ApiUsage { usage, .. })
                if usage.input == 12281 && usage.output == 19
        ));
    }

    #[test]
    fn cumulative_usage_seeds_on_setup_and_computes_per_model_deltas_and_resets() {
        let mut tracker = AcpUsageTracker::default();
        // Restored session during load: seed baseline, emit only ContextUsage.
        let setup = tracker.observe_setup_usage_update(&json!({
            "sessionUpdate": "usage_update",
            "used": 40000,
            "size": 200000,
            "cost": { "amount": 0.50, "currency": "USD" },
            "cumulativeUsage": {
                "totalTokens": 100000,
                "inputTokens": 90000,
                "outputTokens": 10000,
                "cachedReadTokens": 60000,
                "models": [
                    {
                        "model": "claude-sonnet-5-6",
                        "usage": {
                            "totalTokens": 100000,
                            "inputTokens": 90000,
                            "outputTokens": 10000,
                            "cachedReadTokens": 60000
                        }
                    }
                ]
            }
        }));
        assert_eq!(
            setup,
            Some(AgentEvent::ContextUsage {
                tokens: Some(40000),
                window: Some(200000)
            })
        );

        // Next update adds 5000 tokens + $0.05 USD on same model.
        let delta1 = tracker.observe_usage_update(
            &json!({
                "sessionUpdate": "usage_update",
                "used": 45000,
                "size": 200000,
                "cost": { "amount": 0.55, "currency": "USD" },
                "cumulativeUsage": {
                    "totalTokens": 105000,
                    "inputTokens": 94000,
                    "outputTokens": 11000,
                    "cachedReadTokens": 63000,
                    "models": [
                        {
                            "model": "claude-sonnet-5-6",
                            "usage": {
                                "totalTokens": 105000,
                                "inputTokens": 94000,
                                "outputTokens": 11000,
                                "cachedReadTokens": 63000
                            }
                        }
                    ]
                }
            }),
            Some("fallback"),
        );
        assert!(matches!(
            delta1.first(),
            Some(AgentEvent::ApiUsage { model, usage })
                if model == "claude-sonnet-5-6"
                    && usage.input == 1000
                    && usage.cache_read == 3000
                    && usage.output == 1000
                    && usage.cost_nanos == 50_000_000
        ));

        // Non-USD currency must not be recorded as USD cost_nanos.
        let eur = tracker.observe_usage_update(
            &json!({
                "sessionUpdate": "usage_update",
                "used": 1000,
                "size": 200000,
                "cost": { "amount": 9.99, "currency": "EUR" },
                "cumulativeUsage": {
                    "totalTokens": 1000,
                    "inputTokens": 800,
                    "outputTokens": 200
                }
            }),
            Some("unknown-eur-model"),
        );
        assert!(matches!(
            eur.first(),
            Some(AgentEvent::ApiUsage { usage, .. }) if usage.tokens() == 1000 && usage.cost_nanos == 0
        ));
    }

    #[test]
    fn quota_exceeded_error_and_antigravity_tier_format_cleanly() {
        assert_eq!(
            format_quota_exceeded_error(
                r#"session/prompt: 5-hour limit reached (code -32003): {"poolId":"plan","meterId":"five_hour","resetsAt":"2026-10-06T18:00:00Z"}"#
            ).as_deref(),
            Some("5-hour limit reached (resets 2026-10-06T18:00:00Z)")
        );
        assert_eq!(
            format_quota_exceeded_error("session/prompt: Quota reached (code -32003)").as_deref(),
            Some("Quota reached")
        );
        assert_eq!(
            format_quota_exceeded_error("session/prompt: Invalid request (code -32600)"),
            None
        );

        assert_eq!(
            antigravity_tier_label(&json!({
                "_meta": { "antigravity": { "tier": { "id": "g1-ultra-tier", "name": "Google AI Ultra" } } }
            })).as_deref(),
            Some("Google AI Ultra")
        );
        assert_eq!(
            antigravity_tier_label(&json!({
                "_meta": { "antigravity": { "tier": { "id": "free-tier", "name": "Antigravity" } } }
            })),
            None
        );
    }
}
