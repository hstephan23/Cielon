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
        let model = if model.is_empty()
            || model.len() > 96
            || model.chars().any(char::is_control)
            || (self.models.len() >= MAX_MODELS && !self.models.contains_key(model))
        {
            "other"
        } else {
            model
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
}
