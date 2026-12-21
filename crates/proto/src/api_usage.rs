//! API-equivalent usage. The four token buckets are disjoint. Price each
//! request when it runs so model switches and later price changes don't
//! reprice an existing chat.
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

const MAX_MODELS: usize = 24;
const MAX_MONTHS: usize = 24;
const MAX_DAYS: usize = 90;
/// Leave headroom for the surrounding registry RowOp envelope under MAX_OP_BYTES (16 KiB).
const MAX_SERIALIZED_BYTES: usize = 14 * 1024;

fn is_thinking_label(label: &str) -> bool {
    let words: Vec<&str> = label.split_whitespace().collect();
    if words.is_empty() {
        return false;
    }
    let joined = words.join(" ");
    if matches!(
        joined.as_str(),
        "minimal"
            | "low"
            | "medium"
            | "high"
            | "xhigh"
            | "x-high"
            | "extra high"
            | "extra_high"
            | "max"
            | "ultra"
            | "persistent"
            | "ultracode"
            | "ultrathink"
            | "none"
            | "off"
            | "thinking"
            | "no thinking"
            | "non-thinking"
            | "not thinking"
            | "nothinking"
            | "reasoning"
            | "no reasoning"
            | "non-reasoning"
            | "1m"
            | "200k"
    ) {
        return true;
    }
    let is_effort = |s: &str| {
        matches!(
            s,
            "minimal"
                | "low"
                | "medium"
                | "high"
                | "xhigh"
                | "x-high"
                | "extra high"
                | "extra_high"
                | "max"
                | "ultra"
                | "persistent"
                | "ultracode"
                | "ultrathink"
                | "none"
                | "off"
        )
    };
    if let Some(rest) = joined
        .strip_suffix(" thinking")
        .or_else(|| joined.strip_suffix(" reasoning"))
        .or_else(|| joined.strip_suffix(" effort"))
        .or_else(|| joined.strip_prefix("thinking "))
        .or_else(|| joined.strip_prefix("reasoning "))
        .or_else(|| joined.strip_prefix("effort "))
    {
        return is_effort(rest);
    }
    false
}

fn strip_context_window_suffix(name: &str) -> &str {
    for suffix in ["[1m]", "-1m"] {
        if let Some(stem) = name.strip_suffix(suffix)
            && !stem.is_empty()
        {
            return stem;
        }
    }
    if let Some(stem) = name.strip_suffix("-tiered")
        && stem.starts_with("gemini-")
    {
        return stem;
    }
    name
}

fn strip_parenthesized_thinking_suffix(name: &str) -> &str {
    let Some(without_close) = name.strip_suffix(')') else {
        return name;
    };
    let Some((stem, inner)) = without_close.rsplit_once('(') else {
        return name;
    };
    let stem = stem.trim_end();
    if !stem.is_empty() && is_thinking_label(inner.trim()) {
        return stem;
    }
    name
}

fn strip_delimited_thinking_suffix(name: &str) -> &str {
    const MULTI: &[&str] = &[
        "no-thinking",
        "no_thinking",
        "non-thinking",
        "non_thinking",
        "not-thinking",
        "not_thinking",
        "no-reasoning",
        "no_reasoning",
        "non-reasoning",
        "non_reasoning",
        "extra-high",
        "extra_high",
        "x-high",
        "x_high",
        "thinking-off",
        "thinking-on",
        "thinking-none",
        "thinking-minimal",
        "thinking-low",
        "thinking-medium",
        "thinking-high",
        "thinking-xhigh",
        "thinking-max",
        "effort-none",
        "effort-minimal",
        "effort-low",
        "effort-medium",
        "effort-high",
        "effort-xhigh",
        "effort-max",
    ];
    for suffix in MULTI {
        if let Some(rest) = name.strip_suffix(suffix)
            && let Some(stem) = rest.strip_suffix(['-', '_', ':'])
            && !stem.is_empty()
        {
            return stem;
        }
    }

    const SINGLE: &[&str] = &[
        "thinking",
        "nothinking",
        "reasoning",
        "xhigh",
        "high",
        "medium",
        "low",
        "minimal",
        "none",
        "max",
        "ultra",
        "persistent",
        "ultracode",
        "ultrathink",
    ];
    for suffix in SINGLE {
        if let Some(rest) = name.strip_suffix(suffix)
            && let Some(delim) = rest.as_bytes().last().copied()
            && matches!(delim, b'-' | b'_' | b':')
        {
            let stem = &rest[..rest.len() - 1];
            if stem.is_empty() {
                continue;
            }
            if *suffix == "medium"
                && (stem.starts_with("mistral") || stem.starts_with("devstral"))
            {
                continue;
            }
            if *suffix == "max" && stem.starts_with("qwen") {
                continue;
            }
            if *suffix == "ultra" && stem.starts_with("gemini") {
                continue;
            }
            return stem;
        }
    }

    if let Some(stem) = name.strip_suffix(":off")
        && !stem.is_empty()
    {
        return stem;
    }

    name
}

/// Normalizes a model identifier so usage for the same underlying model is
/// grouped together regardless of thinking/reasoning effort suffixes, context
/// window tags, or vendor prefixes (e.g. `gemini-4-neon-xhigh`,
/// `google/gemini-4-neon-high`, and `gemini-4-neon` all map to `gemini-4-neon`).
pub fn canonical_model_id(model: &str) -> String {
    let owned = model.trim().to_ascii_lowercase();
    if owned.is_empty() {
        return String::new();
    }
    let mut name = owned.as_str();
    if let Some((_, tail)) = name.rsplit_once('/')
        && !tail.is_empty()
        && !matches!(tail, "auto" | "default" | "adaptive" | "fusion" | "other")
    {
        name = tail;
    }
    loop {
        let before = name;
        name = name.trim_end();
        name = strip_context_window_suffix(name);
        name = strip_parenthesized_thinking_suffix(name);
        name = strip_delimited_thinking_suffix(name);
        if name == before {
            break;
        }
    }
    name.trim().to_owned()
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ApiUsage {
    #[serde(skip_serializing_if = "is_zero")]
    pub input: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_read: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub cache_write: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub output: u64,
    /// Billionths of a US dollar, so even a single cached token is counted.
    #[serde(skip_serializing_if = "is_zero")]
    pub cost_nanos: u64,
    #[serde(skip_serializing_if = "is_zero")]
    pub unpriced_tokens: u64,
}

impl ApiUsage {
    pub fn tokens(self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.output)
    }

    pub fn is_zero(&self) -> bool {
        self.tokens() == 0 && self.cost_nanos == 0 && self.unpriced_tokens == 0
    }

    pub fn add_usage(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.output = self.output.saturating_add(other.output);
        self.cost_nanos = self.cost_nanos.saturating_add(other.cost_nanos);
        self.unpriced_tokens = self.unpriced_tokens.saturating_add(other.unpriced_tokens);
    }

    pub fn sub_usage(&mut self, other: Self) {
        self.input = self.input.saturating_sub(other.input);
        self.cache_read = self.cache_read.saturating_sub(other.cache_read);
        self.cache_write = self.cache_write.saturating_sub(other.cache_write);
        self.output = self.output.saturating_sub(other.output);
        self.cost_nanos = self.cost_nanos.saturating_sub(other.cost_nanos);
        self.unpriced_tokens = self.unpriced_tokens.saturating_sub(other.unpriced_tokens);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatUsage {
    pub models: BTreeMap<String, ApiUsage>,
    /// UTC month (`YYYY-MM`) of the usage report, independent of the chat's last activity.
    pub months: BTreeMap<String, ApiUsage>,
    /// UTC day (`YYYY-MM-DD`) of the usage report, retained for daily charts and forecasts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub days: BTreeMap<String, ApiUsage>,
    /// Subset of this chat's usage attributed to native subagents run inside its harness.
    #[serde(default, skip_serializing_if = "ApiUsage::is_zero")]
    pub subagents: ApiUsage,
}

impl ChatUsage {
    pub fn record_subagent(&mut self, model: &str, usage: ApiUsage, at: DateTime<Utc>) {
        self.record(model, usage, at);
        self.subagents.add_usage(usage);
    }

    pub fn record(&mut self, model: &str, usage: ApiUsage, at: DateTime<Utc>) {
        // Keep the registry field below the room's 16 KiB per-op limit,
        // including chats that cycle through many custom model identifiers.
        let canonical = canonical_model_id(model);
        let model = if canonical.is_empty()
            || canonical.len() > 96
            || model.chars().any(char::is_control)
            || canonical.chars().any(char::is_control)
            || (self.models.len() >= MAX_MODELS && !self.models.contains_key(&canonical))
        {
            "other"
        } else {
            canonical.as_str()
        };
        self.models
            .entry(model.to_owned())
            .or_default()
            .add_usage(usage);
        let month = at.format("%Y-%m").to_string();
        self.months.entry(month).or_default().add_usage(usage);
        while self.months.len() > MAX_MONTHS {
            self.months.pop_first();
        }
        let day = at.format("%Y-%m-%d").to_string();
        self.days.entry(day).or_default().add_usage(usage);
        while self.days.len() > MAX_DAYS {
            self.days.pop_first();
        }
        if self.models.len() + self.months.len() + self.days.len() > 40 {
            while self.days.len() > 1
                && serde_json::to_vec(self)
                    .map(|bytes| bytes.len() > MAX_SERIALIZED_BYTES)
                    .unwrap_or(false)
            {
                self.days.pop_first();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn records_daily_buckets_and_deserializes_legacy_payloads_without_days() {
        let legacy: ChatUsage = serde_json::from_str(
            r#"{"models":{"gpt-6":{"input":10,"costNanos":500}},"months":{"2026-12":{"input":10,"costNanos":500}}}"#,
        )
        .unwrap();
        assert!(legacy.days.is_empty());
        assert!(legacy.subagents.is_zero());
        assert_eq!(legacy.months["2026-12"].cost_nanos, 500);

        let mut usage = legacy;
        let t = "2026-12-18T12:00:00Z".parse::<DateTime<Utc>>().unwrap();
        usage.record(
            "gpt-6",
            ApiUsage {
                output: 5,
                cost_nanos: 250,
                ..Default::default()
            },
            t,
        );
        assert_eq!(usage.days["2026-12-18"].output, 5);
        assert_eq!(usage.days["2026-12-18"].cost_nanos, 250);
        assert_eq!(usage.months["2026-12"].cost_nanos, 750);
        assert!(usage.subagents.is_zero());

        usage.record_subagent(
            "gpt-6-mini",
            ApiUsage {
                input: 40,
                output: 10,
                cost_nanos: 120,
                ..Default::default()
            },
            t,
        );
        assert_eq!(usage.subagents.tokens(), 50);
        assert_eq!(usage.subagents.cost_nanos, 120);
        assert_eq!(usage.models["gpt-6-mini"].cost_nanos, 120);
        assert_eq!(usage.months["2026-12"].cost_nanos, 870);
        assert_eq!(usage.days["2026-12-18"].cost_nanos, 370);
        let round: ChatUsage =
            serde_json::from_value(serde_json::to_value(&usage).unwrap()).unwrap();
        assert_eq!(round, usage);
    }

    #[test]
    fn caps_days_and_stays_under_registry_op_budget() {
        let mut usage = ChatUsage::default();
        let start = "2025-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let heavy = ApiUsage {
            input: 123_456_789,
            cache_read: 987_654_321,
            cache_write: 12_345_678,
            output: 23_456_789,
            cost_nanos: 99_999_999_999,
            unpriced_tokens: 1_000,
        };
        for i in 0..30 {
            let name = format!("provider/{:0>80}-{i}", "model");
            usage.record(&name, heavy, start + Duration::days(i * 30));
        }
        for d in 0..120 {
            usage.record("other", heavy, start + Duration::days(700 + d));
        }
        assert!(usage.models.len() <= MAX_MODELS + 1);
        assert!(usage.months.len() <= MAX_MONTHS);
        assert!(usage.days.len() <= MAX_DAYS);
        let bytes = serde_json::to_vec(&usage).unwrap();
        assert!(
            bytes.len() <= MAX_SERIALIZED_BYTES,
            "ChatUsage serialized to {} bytes (> {MAX_SERIALIZED_BYTES})",
            bytes.len()
        );
    }

    #[test]
    fn canonical_model_id_groups_thinking_and_effort_variants_without_false_positives() {
        for (raw, expected) in [
            ("gemini-4-neon", "gemini-4-neon"),
            ("gemini-4-neon-xhigh", "gemini-4-neon"),
            ("gemini-4-neon-high", "gemini-4-neon"),
            ("gemini-4-neon-medium", "gemini-4-neon"),
            ("gemini-4-neon-low", "gemini-4-neon"),
            ("gemini-4-neon-minimal", "gemini-4-neon"),
            ("gemini-4-neon-extra-high", "gemini-4-neon"),
            ("google/gemini-4-neon-xhigh", "gemini-4-neon"),
            ("Gemini-4-Neon (Extra High)", "gemini-4-neon"),
            ("gemini-helium", "gemini-helium"),
            ("gemini-helium-medium", "gemini-helium"),
            ("gemini-helium-xhigh", "gemini-helium"),
            ("gemini-4-hydrogen-tiered-high", "gemini-4-hydrogen"),
            ("gemini-4-hydrogen-tiered", "gemini-4-hydrogen"),
            ("gemini-3.8-flash-high", "gemini-3.8-flash"),
            ("claude-opus-4-6-thinking", "claude-opus-4-6"),
            ("claude-opus-4-6-no-thinking", "claude-opus-4-6"),
            ("claude-4.5-opus-high-thinking", "claude-4.5-opus"),
            ("claude-4.5-opus-thinking-max", "claude-4.5-opus"),
            ("claude-opus-5-5[1m]", "claude-opus-5-5"),
            ("claude-opus-5-5-ultrathink", "claude-opus-5-5"),
            ("claude-sonnet-4-5:thinking", "claude-sonnet-4-5"),
            ("gpt-6-sol-none", "gpt-6-sol"),
            ("gpt-6.3-astra-persistent", "gpt-6.3-astra"),
            ("glm-5-2-max-1m", "glm-5-2"),
            ("swe-2-high", "swe-2"),
            ("swe-2-max", "swe-2"),
            ("o3-mini-high", "o3-mini"),
            // Distinct model tiers must NOT be stripped:
            ("gemini-3.5-flash-lite", "gemini-3.5-flash-lite"),
            ("gpt-5.4-mini", "gpt-5.4-mini"),
            ("gpt-5.4-nano", "gpt-5.4-nano"),
            ("grok-4-fast", "grok-4-fast"),
            ("qwen-max", "qwen-max"),
            ("qwen3-max", "qwen3-max"),
            ("mistral-medium", "mistral-medium"),
            ("devstral-medium", "devstral-medium"),
            ("gemini-1.0-ultra", "gemini-1.0-ultra"),
            ("thinking", "thinking"),
            ("cursor/auto", "cursor/auto"),
        ] {
            assert_eq!(canonical_model_id(raw), expected, "raw={raw}");
        }

        let mut usage = ChatUsage::default();
        let t = "2026-12-20T04:00:00Z".parse::<DateTime<Utc>>().unwrap();
        usage.record(
            "gemini-helium",
            ApiUsage {
                input: 100,
                cost_nanos: 10,
                ..Default::default()
            },
            t,
        );
        usage.record(
            "gemini-helium-medium",
            ApiUsage {
                input: 200,
                cost_nanos: 20,
                ..Default::default()
            },
            t,
        );
        usage.record_subagent(
            "google/gemini-helium-xhigh",
            ApiUsage {
                input: 300,
                cost_nanos: 30,
                ..Default::default()
            },
            t,
        );
        assert_eq!(usage.models.len(), 1);
        assert_eq!(usage.models["gemini-helium"].input, 600);
        assert_eq!(usage.models["gemini-helium"].cost_nanos, 60);
        assert_eq!(usage.subagents.input, 300);
        assert_eq!(usage.subagents.cost_nanos, 30);
    }
}
