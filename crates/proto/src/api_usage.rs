//! API-equivalent usage. The four token buckets are disjoint. Price each
//! request when it runs so model switches and later price changes don't
//! reprice an existing chat.
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ApiUsage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// Billionths of a US dollar, so even a single cached token is counted.
    pub cost_nanos: u64,
    pub unpriced_tokens: u64,
}

impl ApiUsage {
    pub fn tokens(self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.output)
    }

    pub fn add_usage(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.output = self.output.saturating_add(other.output);
        self.cost_nanos = self.cost_nanos.saturating_add(other.cost_nanos);
        self.unpriced_tokens = self.unpriced_tokens.saturating_add(other.unpriced_tokens);
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatUsage {
    pub models: BTreeMap<String, ApiUsage>,
    /// UTC month of the usage report, independent of the chat's last activity.
    pub months: BTreeMap<String, ApiUsage>,
}

impl ChatUsage {
    pub fn record(&mut self, model: &str, usage: ApiUsage, at: DateTime<Utc>) {
        // Keep the registry field below the room's 16 KiB per-op limit,
        // including chats that cycle through many custom model identifiers.
        let model = if model.is_empty()
            || model.len() > 96
            || model.chars().any(char::is_control)
            || (self.models.len() >= 24 && !self.models.contains_key(model))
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
        while self.months.len() > 24 {
            self.months.pop_first();
        }
    }
}
