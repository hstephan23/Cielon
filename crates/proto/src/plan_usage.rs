use chrono::{DateTime, Utc};

use crate::{AgentUsageWindow, HarnessId};

pub fn from_reply(
    harness: HarnessId,
    body: &serde_json::Value,
) -> Option<(Vec<AgentUsageWindow>, Option<String>)> {
    match harness {
        HarnessId::ClaudeCode => claude_gateway(body).or_else(|| claude(body).map(|windows| (windows, None))),
        HarnessId::Codex => codex(body),
        HarnessId::Antigravity => antigravity(body),
        _ => None,
    }
}

pub fn antigravity(body: &serde_json::Value) -> Option<(Vec<AgentUsageWindow>, Option<String>)> {
    let groups = body.get("groups")?.as_array()?;
    let mut ranked = Vec::new();
    for group in groups {
        let name = group
            .get("displayName")
            .or_else(|| group.get("display_name"))
            .or_else(|| group.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let (group_rank, group_label) = antigravity_group(name);
        for bucket in group.get("buckets").and_then(|b| b.as_array()).into_iter().flatten() {
            if bucket.get("disabled").and_then(|d| d.as_bool()) == Some(true) {
                continue;
            }
            let Some(remaining) = bucket
                .get("remainingFraction")
                .or_else(|| bucket.get("remaining_fraction"))
                .and_then(|v| v.as_f64())
            else {
                continue;
            };
            let (span_rank, span) = antigravity_span(bucket);
            ranked.push((
                (group_rank, group_label.clone(), span_rank),
                AgentUsageWindow {
                    label: format!("{group_label} {span}"),
                    used_fraction: (1.0 - remaining).clamp(0.0, 1.0) as f32,
                    resets_at: parse_when(bucket.get("resetTime").or_else(|| bucket.get("reset_time"))),
                },
            ));
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    let plan = ["paidTier", "currentTier"]
        .iter()
        .filter_map(|tier| body.get(*tier))
        .find(|tier| tier.get("id").and_then(|id| id.as_str()).is_some_and(|id| id != "free-tier"))
        .and_then(|tier| tier.get("name")?.as_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Some((ranked.into_iter().map(|(_, window)| window).collect(), plan))
}

fn antigravity_group(name: &str) -> (u8, String) {
    let lower = name.to_ascii_lowercase();
    if lower.contains("gemini") {
        (0, crate::ANTIGRAVITY_USAGE_GEMINI.to_owned())
    } else if lower.contains("claude") || lower.contains("gpt") {
        (1, crate::ANTIGRAVITY_USAGE_OTHER.to_owned())
    } else {
        let short = name.trim().trim_end_matches(" models").trim_end_matches(" Models").trim();
        (2, if short.is_empty() { "Models".to_owned() } else { short.to_owned() })
    }
}

fn antigravity_span(bucket: &serde_json::Value) -> (u8, String) {
    let window = bucket.get("window").and_then(|w| w.as_str()).unwrap_or_default();
    match window.to_ascii_lowercase().as_str() {
        "5h" => (0, "Session".to_owned()),
        "daily" | "day" | "1d" => (1, "Day".to_owned()),
        "weekly" | "week" | "7d" => (2, "Week".to_owned()),
        "monthly" | "month" | "30d" => (3, "Month".to_owned()),
        _ => {
            let name = bucket
                .get("displayName")
                .or_else(|| bucket.get("display_name"))
                .or_else(|| bucket.get("name"))
                .and_then(|n| n.as_str())
                .map(|n| n.trim_end_matches(" Remaining").trim_end_matches(" Limit").trim())
                .filter(|n| !n.is_empty())
                .unwrap_or("Limit");
            (4, name.to_owned())
        }
    }
}

/// Summary of the gateway's active key. Credits track observed traffic across calendar months.
pub fn claude_gateway(body: &serde_json::Value) -> Option<(Vec<AgentUsageWindow>, Option<String>)> {
    if body.get("schema")?.as_str()? != "zeron.claude-usage.v1" {
        return None;
    }
    let keys = body.get("keys")?.as_array()?;
    if keys.is_empty() {
        return Some((vec![], Some("Gateway · No upstream keys configured".into())));
    }
    if body.get("active_key")?.is_null() {
        return Some((vec![], Some("Gateway · All keys out of credit".into())));
    }
    let active = body.get("active_key")?.as_str()?;
    let key = keys.iter().find(|k| k["label"].as_str() == Some(active))?;
    let requests = key["month"]["requests"].as_u64()?;
    let label: String = active.chars().filter(|c| !c.is_control()).take(48).collect();
    let mut plan = format!("{label} · {requests} requests this month");
    let mut windows = vec![];
    if let (Some(budget), Some(left)) = (key["starting_credit_usd"].as_f64(), key["estimated_remaining_usd"].as_f64())
        && budget.is_finite() && budget > 0. && left.is_finite() && left >= 0.
    {
        plan = format!("{label} · ${left:.2} est. left · {requests} requests this month");
        windows.push(AgentUsageWindow {
            label: "Credit used".into(),
            used_fraction: (1. - left / budget).clamp(0., 1.) as f32,
            resets_at: None,
        });
    }
    Some((windows, Some(plan)))
}

pub fn claude(body: &serde_json::Value) -> Option<Vec<AgentUsageWindow>> {
    let mut windows = Vec::new();
    for (key, label) in [("five_hour", "Session"), ("seven_day", "Week")] {
        if let Some(w) = body.get(key)
            && let Some(utilization) = w.get("utilization").and_then(|v| v.as_f64())
        {
            windows.push(AgentUsageWindow {
                label: label.to_string(),
                used_fraction: (utilization / 100.0) as f32,
                resets_at: parse_when(w.get("resets_at")),
            });
        }
    }
    (!windows.is_empty()).then_some(windows)
}

pub fn codex(body: &serde_json::Value) -> Option<(Vec<AgentUsageWindow>, Option<String>)> {
    let rl = body.get("rate_limit")?;
    let mut windows = Vec::new();
    for key in ["primary_window", "secondary_window"] {
        if let Some(w) = rl.get(key)
            && let Some(used) = w.get("used_percent").and_then(|v| v.as_f64())
        {
            let span = w
                .get("limit_window_seconds")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            windows.push(AgentUsageWindow {
                label: codex_window_label(span).to_string(),
                used_fraction: (used / 100.0) as f32,
                resets_at: parse_when(w.get("reset_at")),
            });
        }
    }
    if windows.is_empty() {
        return None;
    }
    let plan = body
        .get("plan_type")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    Some((windows, codex_plan(plan)))
}

pub fn codex_plan(plan: Option<&str>) -> Option<String> {
    let plan = plan?;
    let mut chars = plan.chars();
    let first = chars.next()?;
    Some(format!(
        "ChatGPT {}{}",
        first.to_uppercase(),
        chars.as_str()
    ))
}

pub fn codex_window_label(span_seconds: i64) -> &'static str {
    const DAY: i64 = 86_400;
    if span_seconds >= 28 * DAY {
        "Month"
    } else if span_seconds >= 5 * DAY {
        "Week"
    } else {
        "Session"
    }
}

pub fn parse_when(value: Option<&serde_json::Value>) -> Option<DateTime<Utc>> {
    match value? {
        serde_json::Value::Number(n) => DateTime::<Utc>::from_timestamp(n.as_i64()?, 0),
        serde_json::Value::String(s) => DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|t| t.with_timezone(&Utc)),
        _ => None,
    }
}

/// Parses an ACP `quota/status` response or `quota/status_update` notification
/// (`{ "pools": [...] }`) into Cielon usage windows in the Agent's display order.
/// Returns `None` if `pools` is missing or not an array; returns `Some(vec![])`
/// for an empty or un-metered snapshot (e.g. API-key sessions).
pub fn acp_quota(body: &serde_json::Value) -> Option<Vec<AgentUsageWindow>> {
    let pools = body.get("pools")?.as_array()?;
    let mut windows = Vec::new();
    let multi_pool = pools.len() > 1;
    for pool in pools {
        let pool_id = pool
            .get("poolId")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or_default();
        let pool_label = pool
            .get("label")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let generic_pool = pool_label
            .as_deref()
            .map(|l| l.to_ascii_lowercase())
            .is_none_or(|l| matches!(l.as_str(), "plan" | "plan usage" | "usage" | "default"))
            && matches!(pool_id, "" | "plan" | "default");
        let Some(meters) = pool.get("meters").and_then(|v| v.as_array()) else {
            continue;
        };
        for meter in meters {
            let Some(used_fraction) = acp_meter_used_fraction(meter) else {
                continue;
            };
            let meter_label = acp_meter_label(meter);
            let label = match pool_label.as_deref() {
                Some(prefix) if multi_pool || !generic_pool => {
                    combine_acp_quota_label(prefix, &meter_label)
                }
                _ => meter_label,
            };
            windows.push(AgentUsageWindow {
                label,
                used_fraction,
                resets_at: parse_when(meter.get("resetsAt")),
            });
        }
    }
    Some(windows)
}

fn acp_meter_used_fraction(meter: &serde_json::Value) -> Option<f32> {
    if let Some(pct) = meter.get("usedPercent").and_then(|v| v.as_f64())
        && pct.is_finite()
    {
        return Some((pct / 100.0).clamp(0.0, 1.0) as f32);
    }
    if let Some(limit) = meter.get("limit").and_then(|v| v.as_f64())
        && limit.is_finite()
        && limit > 0.0
    {
        if let Some(used) = meter.get("used").and_then(|v| v.as_f64())
            && used.is_finite()
        {
            return Some((used / limit).clamp(0.0, 1.0) as f32);
        }
        if let Some(remaining) = meter.get("remaining").and_then(|v| v.as_f64())
            && remaining.is_finite()
        {
            return Some((1.0 - remaining / limit).clamp(0.0, 1.0) as f32);
        }
    }
    if meter.get("status").and_then(|v| v.as_str()) == Some("exceeded") {
        return Some(1.0);
    }
    None
}

fn acp_meter_label(meter: &serde_json::Value) -> String {
    if let Some(label) = meter
        .get("label")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return label.to_owned();
    }
    if let Some(window) = meter
        .get("window")
        .and_then(|v| v.as_str())
        .and_then(iso8601_window_label)
    {
        return window;
    }
    let id = meter
        .get("meterId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or_default();
    match id.to_ascii_lowercase().as_str() {
        "five_hour" | "5h" | "session" => "Session".to_owned(),
        "daily" | "day" | "1d" => "Day".to_owned(),
        "seven_day" | "weekly" | "week" | "7d" => "Week".to_owned(),
        "monthly" | "month" | "30d" => "Month".to_owned(),
        "" => "Limit".to_owned(),
        other => {
            let pretty = other.replace(['_', '-'], " ");
            let mut chars = pretty.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => "Limit".to_owned(),
            }
        }
    }
}

fn iso8601_window_label(raw: &str) -> Option<String> {
    let s = raw.trim().to_ascii_uppercase();
    let rest = s.strip_prefix('P')?;
    if rest.is_empty() {
        return None;
    }
    match rest {
        "T5H" => return Some("Session".to_owned()),
        "1D" | "T24H" => return Some("Day".to_owned()),
        "7D" | "1W" | "T168H" => return Some("Week".to_owned()),
        "1M" | "30D" | "31D" => return Some("Month".to_owned()),
        _ => {}
    }
    let (date_part, time_part) = match rest.split_once('T') {
        Some((d, t)) => (d, t),
        None => (rest, ""),
    };
    let mut parts = Vec::new();
    let mut parse_segment = |segment: &str, is_time: bool| -> Option<()> {
        let mut num = String::new();
        for ch in segment.chars() {
            if ch.is_ascii_digit() {
                num.push(ch);
            } else {
                let n: u64 = num.parse().ok()?;
                num.clear();
                let unit = match (is_time, ch) {
                    (false, 'Y') => "y",
                    (false, 'M') => "mo",
                    (false, 'W') => "w",
                    (false, 'D') => "d",
                    (true, 'H') => "h",
                    (true, 'M') => "m",
                    (true, 'S') => "s",
                    _ => return None,
                };
                if n > 0 {
                    parts.push(format!("{n}{unit}"));
                }
            }
        }
        num.is_empty().then_some(())
    };
    parse_segment(date_part, false)?;
    parse_segment(time_part, true)?;
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn combine_acp_quota_label(pool_label: &str, meter_label: &str) -> String {
    let pool_lower = pool_label.to_ascii_lowercase();
    let meter_lower = meter_label.to_ascii_lowercase();
    if meter_lower.is_empty() || meter_lower == "quota" || meter_lower == "limit" {
        return pool_label.to_owned();
    }
    if meter_lower == pool_lower || meter_lower.starts_with(&format!("{pool_lower} ")) {
        return meter_label.to_owned();
    }
    if pool_lower.contains("weekly") && matches!(meter_lower.as_str(), "week" | "weekly" | "weekly limit") {
        return pool_label.to_owned();
    }
    if pool_lower == "plan usage" || pool_lower == "plan" {
        return meter_label.to_owned();
    }
    format!("{pool_label} {meter_label}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_limits_by_group_and_span() {
        let body = serde_json::json!({
            "groups": [{
                "displayName": "Claude and GPT models",
                "description": "Models within this group: Claude Opus, Claude Sonnet, GPT-OSS",
                "buckets": [
                    { "bucketId": "3p-weekly", "displayName": "Weekly Limit Remaining", "window": "weekly",
                      "resetTime": "2026-11-26T21:17:50Z", "remainingFraction": 0.75 },
                    { "bucketId": "3p-5h", "displayName": "Five Hour Limit Remaining", "window": "5h",
                      "resetTime": "2026-11-20T02:17:50Z", "remainingFraction": 1 }
                ]
            }],
            "currentTier": { "id": "free-tier", "name": "Antigravity" },
            "paidTier": { "id": "g1-ultra-tier", "name": "Google AI Ultra" }
        });
        let (windows, plan) = antigravity(&body).unwrap();
        let labels: Vec<&str> = windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["Claude & GPT Session", "Claude & GPT Week"]);
        assert_eq!(windows[0].used_fraction, 0.0);
        assert!((windows[1].used_fraction - 0.25).abs() < 1e-6);
        assert_eq!(windows[1].resets_at.unwrap().to_rfc3339(), "2026-11-26T21:17:50+00:00");
        assert_eq!(plan.as_deref(), Some("Google AI Ultra"));
        assert_eq!(from_reply(HarnessId::Antigravity, &body).unwrap().0.len(), 2);
    }

    #[test]
    fn antigravity_orders_gemini_first_and_skips_what_isnt_a_meter() {
        let body = serde_json::json!({
            "groups": [
                { "displayName": "Claude and GPT models", "buckets": [{ "window": "weekly", "remainingFraction": 0.5 }] },
                { "displayName": "Gemini Models", "buckets": [
                    { "window": "weekly", "remainingFraction": 0.9 },
                    { "window": "5h", "remainingFraction": 0.2 },
                    { "window": "daily", "disabled": true, "remainingFraction": 0.0 },
                    { "displayName": "Requests", "remainingAmount": "100" }
                ] },
                { "displayName": "Imagen models", "buckets": [{ "displayName": "Daily Limit Remaining", "remainingFraction": 1.4 }] }
            ],
            "currentTier": { "id": "free-tier", "name": "Antigravity" }
        });
        let (windows, plan) = antigravity(&body).unwrap();
        let labels: Vec<&str> = windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["Gemini Session", "Gemini Week", "Claude & GPT Week", "Imagen Daily"]);
        assert!((windows[0].used_fraction - 0.8).abs() < 1e-6);
        assert_eq!(windows[3].used_fraction, 0.0, "clamped");
        assert_eq!(plan, None);
        assert_eq!(antigravity(&serde_json::json!({ "error": "x" })), None);
        assert_eq!(antigravity(&serde_json::json!({ "groups": [] })), Some((Vec::new(), None)));
    }

    #[test]
    fn antigravity_accepts_cli_1_6_name_fields_on_groups_and_buckets() {
        let body = serde_json::json!({
            "groups": [
                {
                    "name": "Gemini Models",
                    "buckets": [
                        { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.56875, "reset_time": "2026-12-27T03:10:04Z" },
                        { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.89135, "reset_time": "2026-12-23T01:10:35Z" }
                    ]
                },
                {
                    "name": "Claude and GPT models",
                    "buckets": [
                        { "id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1 },
                        { "id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 1 }
                    ]
                }
            ]
        });
        let (windows, plan) = antigravity(&body).unwrap();
        let labels: Vec<&str> = windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Gemini Session", "Gemini Week", "Claude & GPT Session", "Claude & GPT Week"]
        );
        assert!((windows[0].used_fraction - (1.0 - 0.89135)).abs() < 1e-5);
        assert!((windows[1].used_fraction - (1.0 - 0.56875)).abs() < 1e-5);
        assert_eq!(windows[2].used_fraction, 0.0);
        assert_eq!(plan, None);
    }

    #[test]
    fn acp_quota_maps_pools_meters_iso_windows_and_skips_unmetered_balances() {
        let claude_like = serde_json::json!({
            "pools": [
                {
                    "poolId": "plan",
                    "label": "Plan usage",
                    "state": "exhausted",
                    "meters": [
                        { "meterId": "five_hour", "label": "5-hour limit", "usedPercent": 100, "window": "PT5H", "resetsAt": "2026-10-06T18:00:00Z", "status": "exceeded" },
                        { "meterId": "seven_day", "label": "Weekly limit", "usedPercent": 64, "window": "P7D", "resetsAt": "2026-10-09T09:00:00Z", "status": "ok" }
                    ]
                },
                {
                    "poolId": "seven_day_opus",
                    "label": "Opus weekly",
                    "state": "available",
                    "meters": [
                        { "meterId": "seven_day", "usedPercent": 20, "window": "P7D" }
                    ]
                },
                {
                    "poolId": "extra_usage",
                    "label": "Extra usage",
                    "state": "available",
                    "meters": [
                        { "meterId": "monthly_cap", "label": "Monthly spend limit", "used": 12.4, "limit": 50, "unit": "USD", "resetsAt": "2026-11-01T00:00:00Z" }
                    ]
                },
                {
                    "poolId": "disabled_pool",
                    "label": "Org cap",
                    "state": "unavailable",
                    "meters": []
                }
            ]
        });
        let windows = acp_quota(&claude_like).unwrap();
        let labels: Vec<&str> = windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(
            labels,
            ["5-hour limit", "Weekly limit", "Opus weekly", "Extra usage Monthly spend limit"]
        );
        assert_eq!(windows[0].used_fraction, 1.0);
        assert!((windows[1].used_fraction - 0.64).abs() < 1e-6);
        assert!((windows[2].used_fraction - 0.20).abs() < 1e-6);
        assert!((windows[3].used_fraction - 0.248).abs() < 1e-5);
        assert_eq!(windows[0].resets_at.unwrap().to_rfc3339(), "2026-10-06T18:00:00+00:00");

        let codex_like = serde_json::json!({
            "pools": [
                {
                    "poolId": "codex",
                    "state": "available",
                    "meters": [
                        { "meterId": "primary", "usedPercent": 42, "window": "PT5H" },
                        { "meterId": "secondary", "usedPercent": 17, "window": "P7D" }
                    ]
                },
                {
                    "poolId": "credits",
                    "label": "Credits",
                    "state": "available",
                    "meters": [
                        { "meterId": "balance", "remaining": 118.5, "unit": "credits" },
                        { "meterId": "spend_cap", "label": "Monthly spend limit", "used": 31.5, "limit": 150, "unit": "credits", "window": "P1M" }
                    ]
                }
            ]
        });
        let codex_windows = acp_quota(&codex_like).unwrap();
        let labels: Vec<&str> = codex_windows.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["Session", "Week", "Credits Monthly spend limit"]);
        assert!((codex_windows[0].used_fraction - 0.42).abs() < 1e-6);
        assert!((codex_windows[2].used_fraction - 0.21).abs() < 1e-6);

        assert_eq!(acp_quota(&serde_json::json!({ "pools": [] })), Some(Vec::new()));
        assert_eq!(acp_quota(&serde_json::json!({ "error": "nope" })), None);
    }
}
