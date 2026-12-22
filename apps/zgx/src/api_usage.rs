//! Both views read the same WatchChats rows. No transcript loads or extra
//! subscriptions, including for chats on another device or in the archive.
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use serde_json::Value as Json;
use cielon_proto::{ApiUsage, ChatUsage};
use zgx_script::Value;

const NANOS_PER_USD: f64 = 1_000_000_000.0;
const PAST_MONTHS: i32 = 11; // plus current month = 12 actual months
const FUTURE_MONTHS: i32 = 6;
const PAST_DAYS: i64 = 89; // plus today = 90 actual days
const FUTURE_DAYS: i64 = 31;
const TOP_MODELS: usize = 12;
const TOP_CHATS: usize = 10;

fn nanos_to_usd(nanos: u64) -> f64 {
    nanos as f64 / NANOS_PER_USD
}

fn model_group_key(model: &str) -> String {
    let canonical = cielon_proto::api_usage::canonical_model_id(model);
    if canonical.is_empty()
        || canonical.len() > 96
        || model.chars().any(char::is_control)
        || canonical.chars().any(char::is_control)
    {
        "other".to_owned()
    } else {
        canonical
    }
}

fn summary(usage: ApiUsage) -> Vec<(&'static str, Value)> {
    vec![
        ("tokens", Value::Num(usage.tokens() as f64)),
        ("usd", Value::Num(nanos_to_usd(usage.cost_nanos))),
        ("unpriced", Value::Num(usage.unpriced_tokens as f64)),
    ]
}

fn chat_value(
    models_map: BTreeMap<String, ApiUsage>,
    subagents: ApiUsage,
    delegated_chats: u32,
) -> Value {
    let mut total = ApiUsage::default();
    let mut rows = Vec::new();
    for (model, usage) in models_map {
        if usage.tokens() > 0 {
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
    if subagents.tokens() > 0 {
        let mut main = total;
        main.sub_usage(subagents);
        fields.push(("main", Value::record(summary(main))));
        let mut sub_fields = summary(subagents);
        sub_fields.push(("chats", Value::Num(f64::from(delegated_chats))));
        fields.push(("subagents", Value::record(sub_fields)));
    }
    Value::record(fields)
}

fn parse_chat_models(value: &Json) -> (BTreeMap<String, ApiUsage>, ApiUsage) {
    let mut out: BTreeMap<String, ApiUsage> = BTreeMap::new();
    if let Some(models) = value["models"].as_object() {
        for (model, raw) in models {
            if let Ok(usage) = serde_json::from_value::<ApiUsage>(raw.clone())
                && usage.tokens() > 0
            {
                out.entry(model_group_key(model))
                    .or_default()
                    .add_usage(usage);
            }
        }
    }
    let subagents = value
        .get("subagents")
        .and_then(|raw| serde_json::from_value::<ApiUsage>(raw.clone()).ok())
        .unwrap_or_default();
    (out, subagents)
}

pub fn chat(value: &Json) -> Value {
    let (models, subagents) = parse_chat_models(value);
    chat_value(models, subagents, 0)
}

/// Computes per-chat usage for `chat_id`, rolling up all descendant delegated
/// subagent chats (`childKind == "subagent"`) into the parent's totals and
/// `subagents` breakdown without double-counting nested native subagents.
pub fn chat_with_subagents(chat_id: &str, chats: &HashMap<String, Json>) -> Value {
    let mut models = BTreeMap::<String, ApiUsage>::new();
    let mut subagents = ApiUsage::default();
    let mut delegated_chats = 0u32;

    if let Some(root) = chats.get(chat_id) {
        let (root_models, root_subagents) = parse_chat_models(&root["apiUsage"]);
        for (model, u) in root_models {
            models.entry(model).or_default().add_usage(u);
        }
        subagents.add_usage(root_subagents);
    }

    // Index delegated subagent children by parentChatId and walk the subtree.
    let mut by_parent: HashMap<&str, Vec<(&str, &Json)>> = HashMap::new();
    for (id, row) in chats {
        if row["childKind"].as_str() == Some("subagent")
            && let Some(parent) = row["parentChatId"].as_str().filter(|p| !p.is_empty())
        {
            by_parent.entry(parent).or_default().push((id.as_str(), row));
        }
    }

    let mut visited: HashSet<&str> = HashSet::from([chat_id]);
    let mut stack: Vec<&str> = vec![chat_id];
    while let Some(cur) = stack.pop() {
        let Some(children) = by_parent.get(cur) else {
            continue;
        };
        for &(child_id, row) in children {
            if !visited.insert(child_id) {
                continue;
            }
            stack.push(child_id);
            let (child_models, _) = parse_chat_models(&row["apiUsage"]);
            let mut child_total = ApiUsage::default();
            for (model, u) in child_models {
                child_total.add_usage(u);
                models.entry(model).or_default().add_usage(u);
            }
            if child_total.tokens() > 0 {
                subagents.add_usage(child_total);
                delegated_chats = delegated_chats.saturating_add(1);
            }
        }
    }

    chat_value(models, subagents, delegated_chats)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Bucket {
    usage: ApiUsage,
    chats: u32,
}

impl Bucket {
    fn add(&mut self, usage: ApiUsage) {
        self.usage.add_usage(usage);
        self.chats = self.chats.saturating_add(1);
    }

    fn sub(&mut self, usage: ApiUsage) {
        self.usage.sub_usage(usage);
        self.chats = self.chats.saturating_sub(1);
    }

    fn is_empty(&self) -> bool {
        self.chats == 0 && self.usage.tokens() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChatMeta {
    title: Option<String>,
    project: Option<String>,
    archived: bool,
    parent_chat_id: Option<String>,
    is_subagent: bool,
}

impl ChatMeta {
    fn from_json(row: &Json) -> Self {
        let title = row["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let project = row["spaceId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let archived = row["archived"].as_bool().unwrap_or(false);
        let parent_chat_id = row["parentChatId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let is_subagent = row["childKind"].as_str() == Some("subagent");
        Self {
            title,
            project,
            archived,
            parent_chat_id,
            is_subagent,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChatSnapshot {
    usage: ChatUsage,
    lifetime: ApiUsage,
    meta: ChatMeta,
}

impl ChatSnapshot {
    fn from_json(row: &Json) -> Option<Self> {
        let raw = row.get("apiUsage")?;
        if raw.is_null() {
            return None;
        }
        let mut usage: ChatUsage = serde_json::from_value(raw.clone()).ok()?;
        let mut grouped_models = BTreeMap::<String, ApiUsage>::new();
        for (model, u) in std::mem::take(&mut usage.models) {
            if u.tokens() > 0 {
                grouped_models
                    .entry(model_group_key(&model))
                    .or_default()
                    .add_usage(u);
            }
        }
        usage.models = grouped_models;
        usage.months.retain(|_, u| u.tokens() > 0);
        usage.days.retain(|_, u| u.tokens() > 0);
        let lifetime = lifetime_usage(&usage);
        if lifetime.tokens() == 0 {
            return None;
        }
        Some(Self {
            usage,
            lifetime,
            meta: ChatMeta::from_json(row),
        })
    }
}

fn sum_map(map: &BTreeMap<String, ApiUsage>) -> ApiUsage {
    let mut out = ApiUsage::default();
    for u in map.values() {
        out.add_usage(*u);
    }
    out
}

fn lifetime_usage(usage: &ChatUsage) -> ApiUsage {
    let by_model = sum_map(&usage.models);
    if by_model.tokens() > 0 {
        return by_model;
    }
    let by_month = sum_map(&usage.months);
    if by_month.tokens() > 0 {
        return by_month;
    }
    sum_map(&usage.days)
}

fn add_months(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let zero_based = year * 12 + (month as i32 - 1) + delta;
    let y = zero_based.div_euclid(12);
    let m = (zero_based.rem_euclid(12) + 1) as u32;
    (y, m)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let Some(start) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return 30;
    };
    let (ny, nm) = add_months(year, month, 1);
    let Some(end) = NaiveDate::from_ymd_opt(ny, nm, 1) else {
        return 30;
    };
    (end - start).num_days().max(1) as u32
}

fn parse_month_key(key: &str) -> Option<(i32, u32)> {
    let (y, m) = key.split_once('-')?;
    let year: i32 = y.parse().ok()?;
    let month: u32 = m.parse().ok()?;
    (1..=12).contains(&month).then_some((year, month))
}

#[derive(Default)]
pub struct Tracker {
    seeded: bool,
    day_start: i64,
    day_end: i64,
    today: NaiveDate,
    month_key: String,
    chats: HashMap<String, ChatSnapshot>,
    chat_meta: HashMap<String, ChatMeta>,
    months: BTreeMap<String, Bucket>,
    days: BTreeMap<String, Bucket>,
    models: BTreeMap<String, Bucket>,
    total: ApiUsage,
    cached: Option<(Value, Value)>,
}

impl Tracker {
    pub fn next_change(&self) -> Option<i64> {
        (!self.chats.is_empty()).then_some(self.day_end)
    }

    pub fn update(&mut self, id: &str, chat: Option<&Json>) {
        if !self.seeded {
            return;
        }
        self.apply(id, chat);
    }

    fn apply(&mut self, id: &str, chat: Option<&Json>) {
        let next_meta = chat.map(ChatMeta::from_json);
        let meta_changed = self.chat_meta.get(id) != next_meta.as_ref();
        if meta_changed {
            match next_meta {
                Some(meta) => {
                    self.chat_meta.insert(id.to_owned(), meta);
                }
                None => {
                    self.chat_meta.remove(id);
                }
            }
            self.cached = None;
        }
        let next = chat.and_then(ChatSnapshot::from_json);
        if self.chats.get(id) == next.as_ref() {
            return;
        }
        if let Some(old) = self.chats.remove(id) {
            self.total.sub_usage(old.lifetime);
            for (k, u) in &old.usage.months {
                if let Some(b) = self.months.get_mut(k) {
                    b.sub(*u);
                    if b.is_empty() {
                        self.months.remove(k);
                    }
                }
            }
            for (k, u) in &old.usage.days {
                if let Some(b) = self.days.get_mut(k) {
                    b.sub(*u);
                    if b.is_empty() {
                        self.days.remove(k);
                    }
                }
            }
            for (k, u) in &old.usage.models {
                if let Some(b) = self.models.get_mut(k) {
                    b.sub(*u);
                    if b.is_empty() {
                        self.models.remove(k);
                    }
                }
            }
        }
        if let Some(next) = next {
            self.total.add_usage(next.lifetime);
            for (k, u) in &next.usage.months {
                self.months.entry(k.clone()).or_default().add(*u);
            }
            for (k, u) in &next.usage.days {
                self.days.entry(k.clone()).or_default().add(*u);
            }
            for (k, u) in &next.usage.models {
                self.models.entry(k.clone()).or_default().add(*u);
            }
            self.chats.insert(id.to_owned(), next);
        }
        self.cached = None;
    }

    fn sync_clock(&mut self, now: i64, chats: &Json) {
        if !self.seeded {
            self.seeded = true;
            for chat in chats.as_array().into_iter().flatten() {
                if let Some(id) = chat["id"].as_str() {
                    self.apply(id, Some(chat));
                }
            }
        }
        if self.day_end == 0 || !(self.day_start..self.day_end).contains(&now) {
            let date = DateTime::<Utc>::from_timestamp(now, 0)
                .unwrap_or_default()
                .date_naive();
            let start = date
                .and_hms_opt(0, 0, 0)
                .expect("midnight is valid")
                .and_utc()
                .timestamp();
            self.day_start = start;
            self.day_end = start + 86_400;
            self.today = date;
            self.month_key = format!("{:04}-{:02}", date.year(), date.month());
            self.cached = None;
        }
    }

    /// Returns `(monthly_usage, api_costs)` ready for `sessions.now`.
    pub fn values(&mut self, now: i64, chats: &Json) -> (Value, Value) {
        self.sync_clock(now, chats);
        if let Some(cached) = &self.cached {
            return cached.clone();
        }
        let built = self.build();
        self.cached = Some(built.clone());
        built
    }

    fn burn_rate(&self, cur_month_bucket: Bucket, unattributed_month_nanos: u64) -> (f64, &'static str, u32) {
        let cur_month_nanos = cur_month_bucket.usage.cost_nanos;
        let cur_month_usd = nanos_to_usd(cur_month_nanos);
        let day_of_month = self.today.day().max(1);

        // Prefer a rolling daily average when daily buckets cover at least 7 calendar
        // days and account for the current month's spend (no pre-upgrade gap).
        let daily_complete = cur_month_nanos == 0
            || unattributed_month_nanos.saturating_mul(100) <= cur_month_nanos;
        if daily_complete
            && let Some(first_key) = self.days.keys().next()
            && let Ok(first_date) = NaiveDate::parse_from_str(first_key, "%Y-%m-%d")
        {
            let coverage = ((self.today - first_date).num_days() + 1).max(1) as u32;
            let picked = if coverage >= 30 {
                Some((30u32, "days_30"))
            } else if coverage >= 14 {
                Some((14u32, "days_14"))
            } else if coverage >= 7 {
                Some((7u32, "days_7"))
            } else {
                None
            };
            if let Some((window, basis)) = picked {
                let mut nanos = 0u64;
                for offset in 0..i64::from(window) {
                    let key = (self.today - Duration::days(offset))
                        .format("%Y-%m-%d")
                        .to_string();
                    if let Some(b) = self.days.get(&key) {
                        nanos = nanos.saturating_add(b.usage.cost_nanos);
                    }
                }
                if nanos > 0 {
                    return (nanos_to_usd(nanos) / f64::from(window), basis, window);
                }
            }
        }

        if cur_month_nanos > 0 {
            return (cur_month_usd / f64::from(day_of_month), "month_pace", day_of_month);
        }

        // At the start of a new month before any new chats run, carry forward the
        // most recent active month's daily pace (within the last 6 months).
        for back in 1..=6 {
            let (y, m) = add_months(self.today.year(), self.today.month(), -back);
            let key = format!("{y:04}-{m:02}");
            if let Some(b) = self.months.get(&key)
                && b.usage.cost_nanos > 0
            {
                let d = days_in_month(y, m);
                return (nanos_to_usd(b.usage.cost_nanos) / f64::from(d), "last_month", d);
            }
        }

        (0.0, "none", 0)
    }

    fn build(&self) -> (Value, Value) {
        let cur_year = self.today.year();
        let cur_month = self.today.month();
        let day_of_month = self.today.day();
        let month_days = days_in_month(cur_year, cur_month);
        let remaining_days = month_days.saturating_sub(day_of_month);

        let cur_bucket = self.months.get(&self.month_key).copied().unwrap_or_default();
        let cur_month_usd = nanos_to_usd(cur_bucket.usage.cost_nanos);

        let month_prefix = format!("{}-", self.month_key);
        let cur_month_daily_nanos: u64 = self
            .days
            .iter()
            .filter(|(k, _)| k.starts_with(&month_prefix))
            .map(|(_, b)| b.usage.cost_nanos)
            .sum();
        let unattributed_month_nanos = cur_bucket
            .usage
            .cost_nanos
            .saturating_sub(cur_month_daily_nanos);

        let (daily_rate_usd, rate_basis, rate_window_days) =
            self.burn_rate(cur_bucket, unattributed_month_nanos);

        let projected_remaining_usd = daily_rate_usd * f64::from(remaining_days);
        let projected_month_usd = cur_month_usd + projected_remaining_usd;
        let projected_annual_usd = daily_rate_usd * 365.0;

        let monthly_usage = if cur_bucket.is_empty() {
            Value::Nil
        } else {
            let mut fields = summary(cur_bucket.usage);
            fields.push(("chats", Value::Num(f64::from(cur_bucket.chats))));
            if projected_month_usd > 0.0 {
                fields.push(("projected_usd", Value::Num(projected_month_usd)));
            }
            Value::record(fields)
        };

        // Monthly series: past 11 months + current month + next 6 future months.
        let mut months_list = Vec::with_capacity((PAST_MONTHS + 1 + FUTURE_MONTHS) as usize);
        let mut projected_next_3m_usd = 0.0;
        let mut active_months = 0u32;
        for delta in -PAST_MONTHS..=FUTURE_MONTHS {
            let (y, m) = add_months(cur_year, cur_month, delta);
            let key = format!("{y:04}-{m:02}");
            let dim = days_in_month(y, m);
            let (kind, bucket, actual_usd, projected_usd) = if delta < 0 {
                let b = self.months.get(&key).copied().unwrap_or_default();
                if !b.is_empty() {
                    active_months += 1;
                }
                ("past", b, nanos_to_usd(b.usage.cost_nanos), 0.0)
            } else if delta == 0 {
                if !cur_bucket.is_empty() {
                    active_months += 1;
                }
                ("current", cur_bucket, cur_month_usd, projected_remaining_usd)
            } else {
                let proj = daily_rate_usd * f64::from(dim);
                if delta <= 3 {
                    projected_next_3m_usd += proj;
                }
                ("future", Bucket::default(), 0.0, proj)
            };
            months_list.push(Value::record([
                ("key", Value::from(key.as_str())),
                ("year", Value::Num(f64::from(y))),
                ("month", Value::Num(f64::from(m))),
                ("days_in_month", Value::Num(f64::from(dim))),
                ("kind", Value::from(kind)),
                ("actual_usd", Value::Num(actual_usd)),
                ("projected_usd", Value::Num(projected_usd)),
                ("total_usd", Value::Num(actual_usd + projected_usd)),
                ("tokens", Value::Num(bucket.usage.tokens() as f64)),
                ("unpriced", Value::Num(bucket.usage.unpriced_tokens as f64)),
                ("chats", Value::Num(f64::from(bucket.chats))),
            ]));
        }

        // Count all historical months with recorded usage (even older than 12m).
        let recorded_months = self
            .months
            .keys()
            .filter(|k| parse_month_key(k).is_some())
            .count()
            .max(active_months as usize) as u32;

        // Daily series: past 89 days + today + next 31 future days.
        let mut days_list = Vec::with_capacity((PAST_DAYS + 1 + FUTURE_DAYS) as usize);
        for offset in -PAST_DAYS..=FUTURE_DAYS {
            let d = self.today + Duration::days(offset);
            let key = d.format("%Y-%m-%d").to_string();
            let (kind, bucket, actual_usd, projected_usd) = if offset < 0 {
                let b = self.days.get(&key).copied().unwrap_or_default();
                ("past", b, nanos_to_usd(b.usage.cost_nanos), 0.0)
            } else if offset == 0 {
                let b = self.days.get(&key).copied().unwrap_or_default();
                ("today", b, nanos_to_usd(b.usage.cost_nanos), 0.0)
            } else {
                ("future", Bucket::default(), 0.0, daily_rate_usd)
            };
            days_list.push(Value::record([
                ("key", Value::from(key.as_str())),
                ("year", Value::Num(f64::from(d.year()))),
                ("month", Value::Num(f64::from(d.month()))),
                ("day", Value::Num(f64::from(d.day()))),
                ("kind", Value::from(kind)),
                ("actual_usd", Value::Num(actual_usd)),
                ("projected_usd", Value::Num(projected_usd)),
                ("tokens", Value::Num(bucket.usage.tokens() as f64)),
                ("unpriced", Value::Num(bucket.usage.unpriced_tokens as f64)),
                ("chats", Value::Num(f64::from(bucket.chats))),
            ]));
        }

        // Models breakdown across all chats.
        let mut model_rows: Vec<(&str, Bucket)> = self
            .models
            .iter()
            .map(|(k, b)| (k.as_str(), *b))
            .collect();
        model_rows.sort_by(|a, b| {
            b.1.usage
                .cost_nanos
                .cmp(&a.1.usage.cost_nanos)
                .then_with(|| b.1.usage.tokens().cmp(&a.1.usage.tokens()))
                .then_with(|| a.0.cmp(b.0))
        });
        let total_model_nanos: u64 = model_rows
            .iter()
            .map(|(_, b)| b.usage.cost_nanos)
            .sum();
        let models_list: Vec<Value> = model_rows
            .into_iter()
            .take(TOP_MODELS)
            .map(|(name, b)| {
                let share = if total_model_nanos > 0 {
                    b.usage.cost_nanos as f64 / total_model_nanos as f64
                } else {
                    0.0
                };
                let mut fields = summary(b.usage);
                fields.extend([
                    ("model", Value::from(name)),
                    ("chats", Value::Num(f64::from(b.chats))),
                    ("share", Value::Num(share)),
                ]);
                Value::record(fields)
            })
            .collect();

        // Top chats breakdown across all chats (including archived), rolling
        // delegated subagent child chats up into their ancestor chat so each
        // conversation reflects its full cost without double-counting.
        #[derive(Default)]
        struct RolledChat<'a> {
            lifetime: ApiUsage,
            month_nanos: u64,
            subagents: ApiUsage,
            subagent_chats: u32,
            meta: Option<&'a ChatMeta>,
        }

        fn owner_of<'a>(start: &'a str, chat_meta: &'a HashMap<String, ChatMeta>) -> &'a str {
            let mut cur = start;
            let mut hops = 0usize;
            while hops < 16 {
                let Some(meta) = chat_meta.get(cur) else {
                    break;
                };
                if !meta.is_subagent {
                    break;
                }
                let Some(parent) = meta.parent_chat_id.as_deref() else {
                    break;
                };
                if parent == cur || !chat_meta.contains_key(parent) {
                    break;
                }
                cur = parent;
                hops += 1;
            }
            cur
        }

        let mut rolled: HashMap<&str, RolledChat<'_>> = HashMap::new();
        let mut global_subagents = ApiUsage::default();
        let mut global_subagent_chats = 0u32;

        for (id, snap) in &self.chats {
            let owner = owner_of(id, &self.chat_meta);
            let entry = rolled.entry(owner).or_insert_with(|| RolledChat {
                meta: self.chat_meta.get(owner),
                ..Default::default()
            });
            entry.lifetime.add_usage(snap.lifetime);
            let month_nanos = snap
                .usage
                .months
                .get(&self.month_key)
                .map_or(0, |u| u.cost_nanos);
            entry.month_nanos = entry.month_nanos.saturating_add(month_nanos);
            if snap.meta.is_subagent {
                global_subagents.add_usage(snap.lifetime);
                global_subagent_chats = global_subagent_chats.saturating_add(1);
                if owner != id.as_str() {
                    entry.subagents.add_usage(snap.lifetime);
                    entry.subagent_chats = entry.subagent_chats.saturating_add(1);
                } else {
                    entry.subagents.add_usage(snap.lifetime);
                }
            } else if snap.usage.subagents.tokens() > 0 {
                global_subagents.add_usage(snap.usage.subagents);
                entry.subagents.add_usage(snap.usage.subagents);
            }
        }

        let mut chat_rows: Vec<(&str, RolledChat<'_>)> = rolled.into_iter().collect();
        chat_rows.sort_by(|a, b| {
            b.1.lifetime
                .cost_nanos
                .cmp(&a.1.lifetime.cost_nanos)
                .then_with(|| b.1.lifetime.tokens().cmp(&a.1.lifetime.tokens()))
                .then_with(|| a.0.cmp(b.0))
        });
        let chats_list: Vec<Value> = chat_rows
            .into_iter()
            .take(TOP_CHATS)
            .map(|(id, row)| {
                let mut fields = summary(row.lifetime);
                fields.extend([
                    ("id", Value::from(id)),
                    (
                        "title",
                        row.meta
                            .and_then(|m| m.title.as_deref())
                            .map_or(Value::Nil, Value::from),
                    ),
                    (
                        "project",
                        row.meta
                            .and_then(|m| m.project.as_deref())
                            .map_or(Value::Nil, Value::from),
                    ),
                    ("archived", Value::Bool(row.meta.is_some_and(|m| m.archived))),
                    ("month_usd", Value::Num(nanos_to_usd(row.month_nanos))),
                ]);
                if row.subagents.tokens() > 0 {
                    fields.push(("subagents_usd", Value::Num(nanos_to_usd(row.subagents.cost_nanos))));
                    fields.push(("subagents_tokens", Value::Num(row.subagents.tokens() as f64)));
                    fields.push(("subagents_unpriced", Value::Num(row.subagents.unpriced_tokens as f64)));
                    fields.push(("subagent_chats", Value::Num(f64::from(row.subagent_chats))));
                }
                Value::record(fields)
            })
            .collect();

        let subagents_summary = if global_subagents.tokens() > 0 {
            let mut fields = summary(global_subagents);
            fields.push(("chats", Value::Num(f64::from(global_subagent_chats))));
            Value::record(fields)
        } else {
            Value::Nil
        };

        let all_time = {
            let mut fields = summary(self.total);
            fields.push(("chats", Value::Num(self.chats.len() as f64)));
            fields.push(("months", Value::Num(f64::from(recorded_months))));
            Value::record(fields)
        };

        let month_actual = {
            let mut fields = summary(cur_bucket.usage);
            fields.push(("chats", Value::Num(f64::from(cur_bucket.chats))));
            Value::record(fields)
        };

        let today_key = self.today.format("%Y-%m-%d").to_string();
        let api_costs = Value::record([
            ("today", Value::from(today_key.as_str())),
            ("current_month", Value::from(self.month_key.as_str())),
            ("year", Value::Num(f64::from(cur_year))),
            ("month", Value::Num(f64::from(cur_month))),
            ("day_of_month", Value::Num(f64::from(day_of_month))),
            ("days_in_month", Value::Num(f64::from(month_days))),
            ("remaining_days", Value::Num(f64::from(remaining_days))),
            ("has_usage", Value::Bool(!self.chats.is_empty())),
            ("has_daily", Value::Bool(!self.days.is_empty())),
            (
                "unattributed_month_usd",
                Value::Num(nanos_to_usd(unattributed_month_nanos)),
            ),
            ("month_actual", month_actual),
            ("all_time", all_time),
            ("subagents", subagents_summary),
            ("daily_rate_usd", Value::Num(daily_rate_usd)),
            ("projected_remaining_usd", Value::Num(projected_remaining_usd)),
            ("projected_month_usd", Value::Num(projected_month_usd)),
            ("projected_next_3m_usd", Value::Num(projected_next_3m_usd)),
            ("projected_annual_usd", Value::Num(projected_annual_usd)),
            ("rate_basis", Value::from(rate_basis)),
            ("rate_window_days", Value::Num(f64::from(rate_window_days))),
            ("months", Value::List(months_list.into())),
            ("days", Value::List(days_list.into())),
            ("models", Value::List(models_list.into())),
            ("chats", Value::List(chats_list.into())),
        ]);

        (monthly_usage, api_costs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn num(v: &Value, field: &str) -> f64 {
        match v.field(field) {
            Some(Value::Num(n)) => *n,
            other => panic!("expected numeric field {field}, got {other:?}"),
        }
    }

    fn text(v: &Value, field: &str) -> String {
        match v.field(field) {
            Some(Value::Str(s)) => s.to_string(),
            other => panic!("expected string field {field}, got {other:?}"),
        }
    }

    #[test]
    fn api_usage_includes_archived_chats_and_tracks_replacements_and_month_rollover() {
        let now = "2026-12-31T23:59:59Z"
            .parse::<DateTime<Utc>>()
            .unwrap()
            .timestamp();
        let mut tracker = Tracker::default();
        let mut chats = json!([
            {"id":"a", "archived":true, "apiUsage":{"months":{"2026-12":{"input":100,"costNanos":200}}}},
            {"id":"b", "apiUsage":{"months":{"2026-12":{"output":20,"costNanos":300}}}},
            {"id":"legacy"}
        ]);
        let (monthly, _) = tracker.values(now, &chats);
        assert_eq!(num(&monthly, "tokens"), 120.0);
        assert_eq!(num(&monthly, "chats"), 2.0);
        assert_eq!(tracker.next_change(), Some(now + 1));

        chats[1]["apiUsage"]["months"]["2026-12"]["costNanos"] = json!(400);
        tracker.update("b", Some(&chats[1]));
        tracker.update("b", Some(&chats[1]));
        let (monthly, _) = tracker.values(now, &chats);
        assert!((num(&monthly, "usd") - 600.0 / NANOS_PER_USD).abs() < 1e-12);

        tracker.update("a", None);
        let (monthly, _) = tracker.values(now, &chats);
        assert!((num(&monthly, "usd") - 400.0 / NANOS_PER_USD).abs() < 1e-12);

        // Next UTC second crosses into 2027-01-01: current month is empty,
        // while future projections carry forward last month's daily pace.
        let (monthly_next, costs_next) = tracker.values(now + 1, &chats);
        assert!(matches!(monthly_next, Value::Nil));
        assert_eq!(text(&costs_next, "current_month"), "2027-01");
        assert_eq!(text(&costs_next, "rate_basis"), "last_month");
        assert!(num(&costs_next, "projected_month_usd") > 0.0);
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

    #[test]
    fn api_costs_projects_month_end_and_future_months_from_month_pace() {
        // Dec 15 of 31 days: $150 spent so far => $10/day pace, 16 remaining days => $310 projected month-end.
        let now = "2026-12-15T12:00:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap()
            .timestamp();
        let chats = json!([
            {
                "id": "c1",
                "title": "Build charts",
                "spaceId": "proj-1",
                "apiUsage": {
                    "models": {
                        "claude-opus-5": {"input": 1000, "costNanos": 180_000_000_000u64},
                        "gpt-6.3-astra": {"input": 500, "costNanos": 70_000_000_000u64}
                    },
                    "months": {
                        "2026-11": {"input": 500, "costNanos": 100_000_000_000u64},
                        "2026-12": {"input": 1000, "costNanos": 150_000_000_000u64}
                    }
                }
            }
        ]);
        let mut tracker = Tracker::default();
        let (monthly, costs) = tracker.values(now, &chats);
        assert!((num(&monthly, "usd") - 150.0).abs() < 1e-6);
        assert!((num(&monthly, "projected_usd") - 310.0).abs() < 1e-6);
        assert_eq!(text(&costs, "rate_basis"), "month_pace");
        assert_eq!(num(&costs, "day_of_month"), 15.0);
        assert_eq!(num(&costs, "remaining_days"), 16.0);
        assert!((num(&costs, "daily_rate_usd") - 10.0).abs() < 1e-6);
        assert!((num(&costs, "projected_remaining_usd") - 160.0).abs() < 1e-6);
        assert!((num(&costs, "projected_month_usd") - 310.0).abs() < 1e-6);
        // Next 3 months: Jan (31d=$310) + Feb 2027 (28d=$280) + Mar (31d=$310) = $900.
        assert!((num(&costs, "projected_next_3m_usd") - 900.0).abs() < 1e-6);
        assert!((num(&costs, "projected_annual_usd") - 3650.0).abs() < 1e-6);
        assert_eq!(costs.field("has_daily"), Some(&Value::Bool(false)));

        let Some(Value::List(months)) = costs.field("months") else {
            panic!("expected months list");
        };
        assert_eq!(months.len(), (PAST_MONTHS + 1 + FUTURE_MONTHS) as usize);
        let cur = months.iter().find(|m| text(m, "key") == "2026-12").unwrap();
        assert_eq!(text(cur, "kind"), "current");
        assert!((num(cur, "actual_usd") - 150.0).abs() < 1e-6);
        assert!((num(cur, "projected_usd") - 160.0).abs() < 1e-6);
        let feb = months.iter().find(|m| text(m, "key") == "2027-02").unwrap();
        assert_eq!(text(feb, "kind"), "future");
        assert!((num(feb, "projected_usd") - 280.0).abs() < 1e-6);
    }

    #[test]
    fn api_costs_uses_rolling_daily_window_when_daily_history_is_available() {
        let now = "2026-12-18T12:00:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap()
            .timestamp();
        let mut days_json = serde_json::Map::new();
        let mut total_nanos = 0u64;
        // 14 consecutive days (Dec 5..=Dec 18), $5/day => $70 total.
        for day in 5..=18 {
            let cost = 5_000_000_000u64;
            total_nanos += cost;
            days_json.insert(
                format!("2026-12-{day:02}"),
                json!({"input": 100, "costNanos": cost}),
            );
        }
        let chats = json!([
            {
                "id": "c1",
                "title": "Daily work",
                "apiUsage": {
                    "models": {"gemini-4-neon": {"input": 1400, "costNanos": total_nanos}},
                    "months": {"2026-12": {"input": 1400, "costNanos": total_nanos}},
                    "days": days_json
                }
            }
        ]);
        let mut tracker = Tracker::default();
        let (_, costs) = tracker.values(now, &chats);
        assert_eq!(costs.field("has_daily"), Some(&Value::Bool(true)));
        assert_eq!(text(&costs, "rate_basis"), "days_14");
        assert_eq!(num(&costs, "rate_window_days"), 14.0);
        assert!((num(&costs, "daily_rate_usd") - 5.0).abs() < 1e-6);
        // $70 actual + 13 remaining days * $5 = $135 projected end of month.
        assert!((num(&costs, "projected_month_usd") - 135.0).abs() < 1e-6);
    }

    #[test]
    fn chat_and_tracker_roll_up_delegated_and_native_subagents_without_double_counting() {
        let now = "2026-12-18T12:00:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap()
            .timestamp();
        let rows = vec![
            json!({
                "id": "parent",
                "title": "Main task",
                "apiUsage": {
                    "models": {
                        "gemini-4-neon": {"input": 100, "costNanos": 1_000_000_000u64},
                        "gemini-3.8-flash": {"input": 50, "costNanos": 200_000_000u64}
                    },
                    "months": {"2026-12": {"input": 150, "costNanos": 1_200_000_000u64}},
                    "subagents": {"input": 50, "costNanos": 200_000_000u64}
                }
            }),
            json!({
                "id": "sub-1",
                "parentChatId": "parent",
                "childKind": "subagent",
                "title": "Subagent 1",
                "apiUsage": {
                    "models": {"gemini-3.8-flash": {"input": 200, "costNanos": 500_000_000u64}},
                    "months": {"2026-12": {"input": 200, "costNanos": 500_000_000u64}},
                    "subagents": {"input": 20, "costNanos": 50_000_000u64}
                }
            }),
            json!({
                "id": "sub-2",
                "parentChatId": "sub-1",
                "childKind": "subagent",
                "title": "Nested subagent",
                "apiUsage": {
                    "models": {"claude-haiku-5-5": {"output": 80, "costNanos": 300_000_000u64}},
                    "months": {"2026-12": {"output": 80, "costNanos": 300_000_000u64}}
                }
            }),
            json!({
                "id": "side-1",
                "parentChatId": "parent",
                "childKind": "side",
                "title": "Side question",
                "apiUsage": {
                    "models": {"gemini-4-neon": {"input": 500, "costNanos": 4_000_000_000u64}},
                    "months": {"2026-12": {"input": 500, "costNanos": 4_000_000_000u64}}
                }
            }),
        ];
        let map: HashMap<String, Json> = rows
            .iter()
            .map(|r| (r["id"].as_str().unwrap().to_owned(), r.clone()))
            .collect();

        // Parent composer rollup includes parent ($1.20) + sub-1 ($0.50) + sub-2 ($0.30) = $2.00,
        // excludes side-1 ($4.00), attributes $0.20 (native) + $0.50 + $0.30 = $1.00 to subagents,
        // and reports $1.00 (100 tokens) for the main agent so main + subagents == total.
        let rolled = chat_with_subagents("parent", &map);
        assert!((num(&rolled, "usd") - 2.0).abs() < 1e-6);
        assert_eq!(num(&rolled, "tokens"), 430.0);
        let main = rolled.field("main").expect("main agent breakdown");
        assert!((num(main, "usd") - 1.0).abs() < 1e-6);
        assert_eq!(num(main, "tokens"), 100.0);
        let sub = rolled.field("subagents").expect("subagents breakdown");
        assert!((num(sub, "usd") - 1.0).abs() < 1e-6);
        assert_eq!(num(sub, "tokens"), 330.0);
        assert_eq!(num(sub, "chats"), 2.0);

        // Global Tracker sums every chat once ($6.00), rolls sub-1 & sub-2 into parent in Top Chats,
        // and reports $1.00 global subagents ($0.20 native + $0.50 + $0.30 delegated).
        let mut tracker = Tracker::default();
        let (monthly, costs) = tracker.values(now, &Json::Array(rows));
        assert!((num(&monthly, "usd") - 6.0).abs() < 1e-6);
        let global_sub = costs.field("subagents").expect("global subagents");
        assert!((num(global_sub, "usd") - 1.0).abs() < 1e-6);
        assert_eq!(num(global_sub, "chats"), 2.0);

        let Some(Value::List(top_chats)) = costs.field("chats") else {
            panic!("expected chats list");
        };
        assert_eq!(top_chats.len(), 2, "side-1 and parent (with sub-1 + sub-2 rolled in)");
        assert_eq!(text(&top_chats[0], "id"), "side-1");
        assert!((num(&top_chats[0], "usd") - 4.0).abs() < 1e-6);
        assert_eq!(text(&top_chats[1], "id"), "parent");
        assert!((num(&top_chats[1], "usd") - 2.0).abs() < 1e-6);
        assert!((num(&top_chats[1], "subagents_usd") - 1.0).abs() < 1e-6);
        assert_eq!(num(&top_chats[1], "subagent_chats"), 2.0);
    }

    #[test]
    fn tracker_and_chat_group_models_across_thinking_approaches_without_double_counting_chats() {
        let now = "2026-12-20T04:40:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap()
            .timestamp();
        let rows = vec![
            // Single chat that used both base and -xhigh thinking levels: counts as 1 chat for gemini-4-neon.
            json!({
                "id": "c1",
                "title": "Mixed effort chat",
                "apiUsage": {
                    "models": {
                        "gemini-4-neon": {"input": 1000, "costNanos": 10_000_000_000u64},
                        "gemini-4-neon-xhigh": {"input": 500, "costNanos": 5_000_000_000u64}
                    },
                    "months": {"2026-12": {"input": 1500, "costNanos": 15_000_000_000u64}}
                }
            }),
            json!({
                "id": "c2",
                "title": "Helium medium",
                "apiUsage": {
                    "models": {
                        "gemini-helium-medium": {"input": 400, "costNanos": 4_000_000_000u64}
                    },
                    "months": {"2026-12": {"input": 400, "costNanos": 4_000_000_000u64}}
                }
            }),
            json!({
                "id": "c3",
                "title": "Helium xhigh and neon high",
                "apiUsage": {
                    "models": {
                        "gemini-helium-xhigh": {"input": 200, "costNanos": 1_000_000_000u64},
                        "google/gemini-4-neon-high": {"input": 100, "costNanos": 5_000_000_000u64}
                    },
                    "months": {"2026-12": {"input": 300, "costNanos": 6_000_000_000u64}}
                }
            }),
        ];

        // Per-chat popover merges gemini-4-neon + gemini-4-neon-xhigh into one model row.
        let map: HashMap<String, Json> = rows
            .iter()
            .map(|r| (r["id"].as_str().unwrap().to_owned(), r.clone()))
            .collect();
        let c1 = chat_with_subagents("c1", &map);
        let Some(Value::List(c1_models)) = c1.field("models") else {
            panic!("expected models list");
        };
        assert_eq!(c1_models.len(), 1);
        assert_eq!(text(&c1_models[0], "model"), "gemini-4-neon");
        assert_eq!(num(&c1_models[0], "tokens"), 1500.0);
        assert!((num(&c1_models[0], "usd") - 15.0).abs() < 1e-6);

        // Settings -> Usage Spend by model groups all variants and preserves unique chat counts.
        let mut tracker = Tracker::default();
        let (_, costs) = tracker.values(now, &Json::Array(rows));
        let Some(Value::List(models)) = costs.field("models") else {
            panic!("expected models list");
        };
        assert_eq!(models.len(), 2);
        assert_eq!(text(&models[0], "model"), "gemini-4-neon");
        assert_eq!(num(&models[0], "tokens"), 1600.0);
        assert!((num(&models[0], "usd") - 20.0).abs() < 1e-6);
        assert_eq!(num(&models[0], "chats"), 2.0, "c1 (counted once) + c3");
        assert!((num(&models[0], "share") - 0.8).abs() < 1e-6);

        assert_eq!(text(&models[1], "model"), "gemini-helium");
        assert_eq!(num(&models[1], "tokens"), 600.0);
        assert!((num(&models[1], "usd") - 5.0).abs() < 1e-6);
        assert_eq!(num(&models[1], "chats"), 2.0, "c2 + c3");
        assert!((num(&models[1], "share") - 0.2).abs() < 1e-6);
    }
}
