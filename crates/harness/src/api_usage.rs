//! Standard USD list rates, checked 2026-12-16.
//! https://developers.openai.com/api/docs/pricing.md
//! https://platform.claude.com/docs/en/about-claude/pricing
//! Prefer the agent's model-specific cost when available (it can also account
//! for cache lifetimes, speed and other provider-specific pricing).
use zeron_proto::{AgentEvent, ApiUsage};

pub(crate) fn nanos(usd: &serde_json::Value) -> u64 {
    usd.as_f64()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(0, |n| (n * 1_000_000_000.).round() as u64)
}

/// Delta between snapshots within one provider process or assistant message.
/// Subtract before pricing; a cumulative count isn't a long-context request.
pub(crate) fn delta(now: ApiUsage, prev: ApiUsage) -> ApiUsage {
    ApiUsage {
        input: now.input.saturating_sub(prev.input),
        output: now.output.saturating_sub(prev.output),
        cache_read: now.cache_read.saturating_sub(prev.cache_read),
        cache_write: now.cache_write.saturating_sub(prev.cache_write),
        cost_nanos: now.cost_nanos.saturating_sub(prev.cost_nanos),
        ..Default::default()
    }
}

pub(crate) fn event(model: &str, usage: ApiUsage) -> Option<AgentEvent> {
    (usage.tokens() > 0).then(|| AgentEvent::ApiUsage {
        model: model.trim().to_owned(),
        usage: estimate(model, usage),
    })
}

pub fn estimate(model: &str, mut usage: ApiUsage) -> ApiUsage {
    if usage.cost_nanos > 0 {
        return usage;
    }
    let name = model.trim().to_ascii_lowercase();
    let name = name.rsplit('/').next().unwrap_or_default();
    let name = name.strip_suffix("[1m]").unwrap_or(name);
    let name = match name.rsplit_once('-') {
        Some((stem, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => name,
    };
    let uncached = usage.cache_read == 0 && usage.cache_write == 0;
    // Nanodollars per token = dollars per million × 1,000. Cache writes use
    // the short TTL rate when the agent exposes only a combined count.
    let (mut input, mut read, mut output, long_context): (u64, u64, u64, bool) = match name {
        "gpt-6.3-astra" | "gpt-6.2-astra" => (8000, 400, 40000, true),
        "gpt-6-astra" => (10000, 1000, 50000, true),
        "gpt-6.2-sol" | "gpt-6.1-sol" => (2000, 100, 10000, true),
        "gpt-6-sol" => (2000, 200, 10000, true),
        "gpt-6.1-terra" => (1000, 50, 5000, true),
        "gpt-6-luna" => (100, 10, 500, true),
        "gpt-5.6-sol" | "gpt-5.5" => (5000, 500, 30000, true),
        "gpt-5.6-terra" => (2000, 200, 12000, true),
        "gpt-5.6-luna" => (200, 20, 1200, true),
        "gpt-5.4" => (2500, 250, 15000, true),
        "gpt-5.5-pro" | "gpt-5.4-pro" if uncached => (30000, 0, 180000, true),
        "gpt-5.4-mini" => (750, 75, 4500, false),
        "gpt-5.4-nano" => (200, 20, 1250, false),
        "gpt-5.2" => (1750, 175, 14000, false),
        "gpt-5.2-pro" if uncached => (21000, 0, 168000, false),
        "gpt-5.1" => (1250, 125, 10000, false),
        "gpt-4.1" => (2000, 500, 8000, false),
        "gpt-4.1-mini" => (400, 100, 1600, false),
        "gpt-4o" => (2500, 1250, 10000, false),
        "gpt-4o-mini" => (150, 75, 600, false),
        "claude-fable-5-2" | "claude-mythos-5-2" => (8000, 200, 40000, false),
        "claude-fable-5-1" | "claude-mythos-5-1" => (10000, 250, 50000, false),
        "claude-fable-5" | "claude-mythos-5" => (10000, 1000, 50000, false),
        "claude-opus-5-5" => (4000, 200, 20000, false),
        "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6"
        | "claude-opus-4-5" => (5000, 500, 25000, false),
        "claude-opus-4-1" | "claude-opus-4" => (15000, 1500, 75000, false),
        "claude-sonnet-5-5" => (2000, 100, 10000, false),
        "claude-sonnet-5" => (2000, 200, 10000, false),
        "claude-sonnet-4-6" | "claude-sonnet-4-5" | "claude-sonnet-4" => (3000, 300, 15000, false),
        "claude-haiku-4-5" => (1000, 100, 5000, false),
        "claude-haiku-5-5" if usage.tokens().saturating_sub(usage.output) > 100_000 => {
            (500, 50, 2500, false)
        }
        "claude-haiku-5-5" => (100, 10, 500, false),
        _ => {
            usage.unpriced_tokens = usage.tokens();
            return usage;
        }
    };
    if long_context && usage.tokens().saturating_sub(usage.output) > 272_000 {
        input *= 2;
        read *= 2;
        output = output * 3 / 2;
    }
    let write = input * 5 / 4;
    usage.cost_nanos = usage
        .input
        .saturating_mul(input)
        .saturating_add(usage.cache_read.saturating_mul(read))
        .saturating_add(usage.cache_write.saturating_mul(write))
        .saturating_add(usage.output.saturating_mul(output));
    usage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_prices_account_for_cache_and_long_requests() {
        let mut usage = ApiUsage {
            input: 100_000,
            cache_read: 160_000,
            cache_write: 12_000,
            output: 1_000,
            ..Default::default()
        };
        assert_eq!(estimate("gpt-6.3-astra", usage).cost_nanos, 1_024_000_000);
        usage.input += 1;
        assert_eq!(
            estimate("openai/gpt-6.3-astra", usage).cost_nanos,
            2_028_016_000
        );
        assert_eq!(estimate("custom-astra", usage).unpriced_tokens, 273_001);
        usage.cost_nanos = 9;
        assert_eq!(estimate("custom-astra", usage), usage);
        assert_eq!(estimate("gpt-6.3-astra", usage), usage);
    }

    #[test]
    fn haiku_prices_depend_on_prompt_size_including_cached_input() {
        let mut usage = ApiUsage {
            input: 99_000,
            cache_read: 1_000,
            output: 1_000,
            ..Default::default()
        };
        assert_eq!(estimate("claude-haiku-5-5", usage).cost_nanos, 10_410_000);
        usage.cache_read += 1;
        assert_eq!(estimate("claude-haiku-5-5", usage).cost_nanos, 52_050_050);
    }
}
