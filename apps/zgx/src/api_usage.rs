//! Both views read the same WatchChats rows. No transcript loads or extra
//! subscriptions, including for chats on another device or in the archive.
use std::collections::HashMap;

use chrono::{DateTime, Datelike, Months};
use serde_json::Value as Json;
use zeron_proto::ApiUsage;
use zgx_script::Value;

fn summary(usage: ApiUsage) -> Vec<(&'static str, Value)> {
    vec![
        ("tokens", Value::Num(usage.tokens() as f64)),
        ("usd", Value::Num(usage.cost_nanos as f64 / 1_000_000_000.)),
        ("unpriced", Value::Num(usage.unpriced_tokens as f64)),
    ]
}

pub fn chat(value: &Json) -> Value {
    let Some(models) = value["models"].as_object() else {
        return Value::Nil;
    };
    let mut total = ApiUsage::default();
    let mut rows = Vec::new();
    for (model, raw) in models {
        if let Ok(usage) = serde_json::from_value::<ApiUsage>(raw.clone()) {
            total.add_usage(usage);
            rows.push((model, usage));
        }
    }
    if total.tokens() == 0 {
        return Value::Nil;
    }
    rows.sort_by_key(|(_, u)| std::cmp::Reverse(u.cost_nanos));
    let models = rows
        .into_iter()
        .map(|(model, u)| {
            let mut fields = summary(u);
            fields.push(("model", Value::from(model.as_str())));
            Value::record(fields)
        })
        .collect::<Vec<_>>();
    let mut fields = summary(total);
    fields.extend([
        ("input", Value::Num(total.input as f64)),
        ("read", Value::Num(total.cache_read as f64)),
        ("write", Value::Num(total.cache_write as f64)),
        ("output", Value::Num(total.output as f64)),
        ("models", Value::List(models.into())),
    ]);
    Value::record(fields)
}

#[derive(Default)]
pub struct Month {
    start: i64,
    end: i64,
    key: String,
    chats: HashMap<String, ApiUsage>,
    total: ApiUsage,
}

impl Month {
    pub fn next_change(&self) -> Option<i64> {
        (!self.chats.is_empty()).then_some(self.end)
    }

    pub fn update(&mut self, id: &str, chat: Option<&Json>) {
        let next = chat
            .and_then(|row| row["apiUsage"]["months"].get(&self.key))
            .and_then(|v| serde_json::from_value::<ApiUsage>(v.clone()).ok())
            .filter(|u| u.tokens() > 0);
        if self.chats.get(id) == next.as_ref() {
            return;
        }
        if let Some(old) = self.chats.remove(id) {
            self.total.input = self.total.input.saturating_sub(old.input);
            self.total.output = self.total.output.saturating_sub(old.output);
            self.total.cache_read = self.total.cache_read.saturating_sub(old.cache_read);
            self.total.cache_write = self.total.cache_write.saturating_sub(old.cache_write);
            self.total.cost_nanos = self.total.cost_nanos.saturating_sub(old.cost_nanos);
            self.total.unpriced_tokens = self
                .total
                .unpriced_tokens
                .saturating_sub(old.unpriced_tokens);
        }
        if let Some(next) = next {
            self.total.add_usage(next);
            self.chats.insert(id.to_owned(), next);
        }
    }

    pub fn value(&mut self, now: i64, chats: &Json) -> Value {
        if !(self.start..self.end).contains(&now) {
            let date = DateTime::from_timestamp(now, 0)
                .unwrap_or_default()
                .date_naive();
            let start = date
                .with_day(1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc();
            *self = Self {
                start: start.timestamp(),
                end: (start + Months::new(1)).timestamp(),
                key: start.format("%Y-%m").to_string(),
                ..Default::default()
            };
            for chat in chats.as_array().into_iter().flatten() {
                if let Some(id) = chat["id"].as_str() {
                    self.update(id, Some(chat));
                }
            }
        }
        if self.chats.is_empty() {
            return Value::Nil;
        }
        let mut fields = summary(self.total);
        fields.push(("chats", Value::Num(self.chats.len() as f64)));
        Value::record(fields)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn api_usage_includes_archived_chats_and_tracks_replacements_and_month_rollover() {
        let now = "2026-12-31T23:59:59Z"
            .parse::<DateTime<chrono::Utc>>()
            .unwrap()
            .timestamp();
        let mut month = Month::default();
        let mut chats = json!([
            {"id":"a", "archived":true, "apiUsage":{"months":{"2026-12":{"input":100,"costNanos":200}}}},
            {"id":"b", "apiUsage":{"months":{"2026-12":{"output":20,"costNanos":300}}}},
            {"id":"legacy"}
        ]);
        month.value(now, &chats);
        assert_eq!(month.total.cost_nanos, 500);
        assert_eq!(month.next_change(), Some(now + 1));
        chats[1]["apiUsage"]["months"]["2026-12"]["costNanos"] = json!(400);
        month.update("b", Some(&chats[1]));
        month.update("b", Some(&chats[1]));
        assert_eq!(month.total.cost_nanos, 600);
        month.update("a", None);
        assert_eq!(month.total.cost_nanos, 400);
        assert!(matches!(month.value(now + 1, &chats), Value::Nil));
        assert_eq!(month.total.tokens(), 0);
    }

    #[test]
    fn api_usage_sums_models_without_assigning_a_price_to_unknown_tokens() {
        let v = chat(&json!({"models":{
            "a":{"input":10,"cacheRead":40,"costNanos":1200000000},
            "b":{"output":2,"unpricedTokens":2}
        }}));
        assert_eq!(v.field("tokens"), Some(&Value::Num(52.)));
        assert_eq!(v.field("unpriced"), Some(&Value::Num(2.)));
        assert_eq!(v.field("usd"), Some(&Value::Num(1.2)));
        assert!(matches!(chat(&Json::Null), Value::Nil));
    }
}
