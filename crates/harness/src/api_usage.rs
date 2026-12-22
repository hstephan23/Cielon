//! Standard USD list rates, checked 2026-12-22.
//! https://developers.openai.com/api/docs/pricing.md
//! https://platform.claude.com/docs/en/about-claude/pricing
//! https://ai.google.dev/gemini-api/docs/pricing
//! https://cloud.google.com/vertex-ai/generative-ai/pricing
//! Prefer the agent's model-specific cost when available (it can also account
//! for cache lifetimes, speed and other provider-specific pricing).
//! Models missing from the compiled table fall back to the runtime cached
//! `models.dev` catalog when populated via [`install_catalog_rates`].
pub mod catalog;

use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};
use cielon_proto::{AgentEvent, ApiUsage};

fn dynamic_catalog() -> &'static RwLock<BTreeMap<String, catalog::ModelRate>> {
    static CATALOG: OnceLock<RwLock<BTreeMap<String, catalog::ModelRate>>> = OnceLock::new();
    CATALOG.get_or_init(|| RwLock::new(BTreeMap::new()))
}

/// Replaces the runtime fallback rate catalog used when a model is not in the
/// compiled-in list. Built-in rates and service-tier multipliers always win.
pub fn install_catalog_rates(rates: BTreeMap<String, catalog::ModelRate>) {
    *dynamic_catalog()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = rates;
}

/// Returns the number of models currently loaded in the runtime fallback catalog.
pub fn catalog_rate_count() -> usize {
    dynamic_catalog()
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ServiceTier {
    #[default]
    Standard,
    Fast,
    Ultrafast,
    Flex,
}

impl ServiceTier {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("fast" | "priority") => Self::Fast,
            Some("ultrafast") => Self::Ultrafast,
            Some("flex") => Self::Flex,
            _ => Self::Standard,
        }
    }
}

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
    event_with_tier(model, ServiceTier::Standard, usage)
}

pub(crate) fn event_with_tier(
    model: &str,
    tier: ServiceTier,
    usage: ApiUsage,
) -> Option<AgentEvent> {
    (usage.tokens() > 0).then(|| AgentEvent::ApiUsage {
        model: model.trim().to_owned(),
        usage: estimate_with_tier(model, tier, usage),
    })
}

fn strip_release_tags(mut name: &str) -> &str {
    name = name.strip_suffix("-cyber-permissive").unwrap_or(name);
    name = name.strip_suffix("-preview").unwrap_or(name);
    if let Some((stem, date)) = name.rsplit_once('-')
        && date.len() == 8
        && date.bytes().all(|b| b.is_ascii_digit())
    {
        name = stem;
    }
    name = name.strip_suffix("-preview").unwrap_or(name);
    name
}

fn normalize_model_name(model: &str) -> String {
    let canonical = cielon_proto::api_usage::canonical_model_id(model);
    let base = canonical.rsplit('/').next().unwrap_or_default();
    let stripped = strip_release_tags(base);
    let recanon = cielon_proto::api_usage::canonical_model_id(stripped);
    strip_release_tags(recanon.rsplit('/').next().unwrap_or_default()).to_owned()
}

fn service_tier_multiplier(name: &str, tier: ServiceTier, prompt_tokens: u64) -> (u64, u64) {
    match tier {
        ServiceTier::Standard => (1, 1),
        ServiceTier::Fast => match name {
            "gpt-6.3-astra" | "gpt-6.2-astra" | "gpt-6-astra" | "gpt-6.2-sol" | "gpt-6.1-sol"
            | "gpt-6-sol" | "gpt-6.1-terra" | "gpt-6-luna" | "gpt-5.6-sol" | "gpt-5.6-terra"
            | "gpt-5.6-luna" | "gpt-5.4-mini" | "gpt-5.3-codex" | "gpt-5.2" | "gpt-5.1" => (2, 1),
            "gpt-5.5" if prompt_tokens <= 272_000 => (5, 2),
            "gpt-5.4" if prompt_tokens <= 272_000 => (2, 1),
            "gpt-4.1" | "gpt-4.1-mini" => (7, 4),
            "gpt-4o" => (17, 10),
            "gpt-4o-mini" => (5, 3),
            _ => (1, 1),
        },
        ServiceTier::Ultrafast => match name {
            // Promotional 3x through 2027-02-28 (6x starting 2027-03-01).
            "gpt-6.2-astra" | "gpt-6.2-sol" => (3, 1),
            "gpt-6-astra" | "gpt-6.1-sol" => (6, 1),
            _ => (1, 1),
        },
        ServiceTier::Flex => match name {
            "gpt-6-astra" | "gpt-6.1-sol" | "gpt-6.1-terra" | "gpt-6-luna" | "gpt-6-sol"
            | "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna" | "gpt-5.5" | "gpt-5.4"
            | "gpt-5.4-pro" | "gpt-5.4-mini" | "gpt-5.4-nano" | "gpt-5.2" | "gpt-5.1" => (1, 2),
            "gpt-5.5-pro" if prompt_tokens <= 272_000 => (1, 2),
            _ => (1, 1),
        },
    }
}

pub fn estimate(model: &str, usage: ApiUsage) -> ApiUsage {
    estimate_with_tier(model, ServiceTier::Standard, usage)
}

fn static_rates(
    name: &str,
    uncached: bool,
    prompt_tokens: u64,
) -> Option<(u64, u64, Option<u64>, u64)> {
    // Nanodollars per token = dollars per million × 1,000. Cache writes use
    // the short TTL rate when the agent exposes only a combined count.
    let (mut input, mut read, mut output, long_context): (u64, u64, u64, bool) = match name {
        "gpt-6.3-astra" | "gpt-6.2-astra" => (8000, 400, 40000, true),
        "gpt-6-astra" => (10000, 1000, 50000, true),
        "gpt-6-cyber" => (20000, 2000, 100000, true),
        "gpt-6.2-sol" | "gpt-6.1-sol" => (2000, 100, 10000, true),
        "gpt-6-sol" => (2000, 200, 10000, true),
        "gpt-6.1-terra" => (1000, 50, 5000, true),
        "gpt-6-luna" => (100, 10, 500, true),
        "gpt-5.6-cyber" => (12500, 1250, 75000, false),
        "gpt-5.6-sol" | "gpt-5.5" => (5000, 500, 30000, true),
        "chat-latest" => (5000, 500, 30000, false),
        "gpt-5.6-terra" => (2000, 200, 12000, true),
        "gpt-5.6-luna" => (200, 20, 1200, true),
        "gpt-5.4" => (2500, 250, 15000, true),
        "gpt-5.5-pro" | "gpt-5.4-pro" if uncached => (30000, 0, 180000, true),
        "gpt-5.4-mini" => (750, 75, 4500, false),
        "gpt-5.4-nano" => (200, 20, 1250, false),
        "gpt-5.3-codex" | "gpt-5.2" => (1750, 175, 14000, false),
        "gpt-5.2-pro" if uncached => (21000, 0, 168000, false),
        "gpt-5.1" => (1250, 125, 10000, false),
        "gpt-4.1" => (2000, 500, 8000, false),
        "gpt-4.1-mini" => (400, 100, 1600, false),
        "gpt-4o" => (2500, 1250, 10000, false),
        "gpt-4o-mini" => (150, 75, 600, false),
        "claude-fable-5-2" | "claude-mythos-5-2" => (8000, 200, 40000, false),
        "claude-fable-5-1" | "claude-mythos-5-1" => (10000, 250, 50000, false),
        "claude-fable-5" | "claude-mythos-5" => (10000, 1000, 50000, false),
        "claude-opus-5-6" | "claude-opus-5-5" => (4000, 200, 20000, false),
        "claude-opus-5" | "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6"
        | "claude-opus-4-5" => (5000, 500, 25000, false),
        "claude-opus-4-1" | "claude-opus-4" => (15000, 1500, 75000, false),
        "claude-sonnet-5-6" | "claude-sonnet-5-5" => (2000, 100, 10000, false),
        "claude-sonnet-5" => (2000, 200, 10000, false),
        "claude-sonnet-4-6" | "claude-sonnet-4-5" | "claude-sonnet-4" => (3000, 300, 15000, false),
        "claude-haiku-4-5" => (1000, 100, 5000, false),
        "claude-haiku-5-5" if prompt_tokens > 100_000 => (500, 50, 2500, false),
        "claude-haiku-5-5" => (100, 10, 500, false),
        // Gemini 4 / Helium (global paid tier, flat across 1M context; Argon routes to Carbon).
        "gemini-4-carbon" | "gemini-4-argon" => (4000, 200, 20000, false),
        "gemini-4-neon" => (3000, 150, 15000, false),
        "gemini-helium" | "gemini-4-helium" | "gemini-4-hydrogen" => (1500, 75, 7500, false),
        // Nano Banana 3 image generation ($1.50/1M input, $30/1M image output ≈ $0.0336 per 1K image).
        "gemini-nano-banana-3" => (1500, 1500, 30000, false),
        // Gemini 3.8 / 3.7 / 3.6 Flash (introductory rate through 2026-12-31;
        // standard rate is $1.50 / $0.15 / $7.50 starting 2027-01-01).
        "gemini-3.8-flash" | "gemini-3.7-flash" | "gemini-3.6-flash" => (750, 75, 3750, false),
        "gemini-3.5-flash-lite" => (300, 30, 2500, false),
        "gemini-3.1-pro" | "gemini-3-pro" | "gemini-pro-agent" if prompt_tokens > 200_000 => {
            (4000, 400, 18000, false)
        }
        "gemini-3.1-pro" | "gemini-3-pro" | "gemini-pro-agent" => (2000, 200, 12000, false),
        "gemini-3-flash" => (500, 50, 3000, false),
        "gemini-2.5-pro" if prompt_tokens > 200_000 => (2500, 250, 15000, false),
        "gemini-2.5-pro" => (1250, 125, 10000, false),
        "gemini-2.5-flash" => (300, 30, 2500, false),
        "gemini-2.5-flash-lite" => (100, 10, 400, false),
        _ => return None,
    };
    if long_context && prompt_tokens > 272_000 {
        input *= 2;
        read *= 2;
        output = output * 3 / 2;
    }
    Some((input, read, None, output))
}

fn lookup_dynamic_rate(
    catalog: &BTreeMap<String, catalog::ModelRate>,
    name: &str,
    prompt_tokens: u64,
) -> Option<(u64, u64, Option<u64>, u64)> {
    let rate = catalog.get(name).or_else(|| {
        name.contains('.')
            .then(|| name.replace('.', "-"))
            .and_then(|dashed| catalog.get(&dashed))
    })?;
    Some(rate.rates_for(prompt_tokens))
}

fn apply_rates(
    name: &str,
    tier: ServiceTier,
    prompt_tokens: u64,
    mut usage: ApiUsage,
    rates: (u64, u64, Option<u64>, u64),
) -> ApiUsage {
    let (mut input, mut read, mut explicit_write, mut output) = rates;
    let (num, den) = service_tier_multiplier(name, tier, prompt_tokens);
    if num != den {
        input = input * num / den;
        read = read * num / den;
        explicit_write = explicit_write.map(|w| w * num / den);
        output = output * num / den;
    }
    let write = explicit_write.unwrap_or(input * 5 / 4);
    usage.cost_nanos = usage
        .input
        .saturating_mul(input)
        .saturating_add(usage.cache_read.saturating_mul(read))
        .saturating_add(usage.cache_write.saturating_mul(write))
        .saturating_add(usage.output.saturating_mul(output));
    usage
}

#[cfg(test)]
fn estimate_with_catalog(
    model: &str,
    tier: ServiceTier,
    mut usage: ApiUsage,
    dynamic: &BTreeMap<String, catalog::ModelRate>,
) -> ApiUsage {
    if usage.cost_nanos > 0 {
        return usage;
    }
    let name = normalize_model_name(model);
    let uncached = usage.cache_read == 0 && usage.cache_write == 0;
    let prompt_tokens = usage.tokens().saturating_sub(usage.output);
    let Some(rates) = static_rates(&name, uncached, prompt_tokens)
        .or_else(|| lookup_dynamic_rate(dynamic, &name, prompt_tokens))
    else {
        usage.unpriced_tokens = usage.tokens();
        return usage;
    };
    apply_rates(&name, tier, prompt_tokens, usage, rates)
}

pub fn estimate_with_tier(model: &str, tier: ServiceTier, mut usage: ApiUsage) -> ApiUsage {
    if usage.cost_nanos > 0 {
        return usage;
    }
    let name = normalize_model_name(model);
    let uncached = usage.cache_read == 0 && usage.cache_write == 0;
    let prompt_tokens = usage.tokens().saturating_sub(usage.output);
    let rates = static_rates(&name, uncached, prompt_tokens).or_else(|| {
        let catalog = dynamic_catalog()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        lookup_dynamic_rate(&catalog, &name, prompt_tokens)
    });
    let Some(rates) = rates else {
        usage.unpriced_tokens = usage.tokens();
        return usage;
    };
    apply_rates(&name, tier, prompt_tokens, usage, rates)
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

    #[test]
    fn gemini_and_antigravity_models_price_with_effort_and_context_tiers() {
        let neon = estimate(
            "gemini-4-neon-xhigh",
            ApiUsage {
                input: 100_000,
                cache_read: 50_000,
                cache_write: 10_000,
                output: 2_000,
                ..Default::default()
            },
        );
        assert_eq!(neon.unpriced_tokens, 0);
        // 100k * 3000 + 50k * 150 + 10k * 3750 + 2k * 15000 = 375_000_000 ($0.375)
        assert_eq!(neon.cost_nanos, 375_000_000);

        let carbon = estimate(
            "google/gemini-4-carbon-high",
            ApiUsage {
                input: 10_000,
                output: 1_000,
                ..Default::default()
            },
        );
        assert_eq!(carbon.cost_nanos, 60_000_000);
        assert_eq!(
            estimate(
                "gemini-4-argon-medium",
                ApiUsage {
                    input: 10_000,
                    output: 1_000,
                    ..Default::default()
                },
            )
            .cost_nanos,
            60_000_000
        );

        let hydrogen = estimate(
            "gemini-4-hydrogen-low",
            ApiUsage {
                input: 10_000,
                output: 1_000,
                ..Default::default()
            },
        );
        assert_eq!(hydrogen.cost_nanos, 22_500_000);
        let hydrogen_tiered = estimate(
            "gemini-4-hydrogen-tiered-high",
            ApiUsage {
                input: 10_000,
                cache_read: 20_000,
                output: 1_000,
                ..Default::default()
            },
        );
        assert_eq!(hydrogen_tiered.unpriced_tokens, 0);
        // 10k*1500 + 20k*75 + 1k*7500 = 24_000_000
        assert_eq!(hydrogen_tiered.cost_nanos, 24_000_000);

        let nano_banana = estimate(
            "gemini-nano-banana-3",
            ApiUsage {
                input: 1_000,
                output: 1_120,
                ..Default::default()
            },
        );
        assert_eq!(nano_banana.unpriced_tokens, 0);
        // 1k*1500 + 1120*30000 = 35_100_000 ($0.0351)
        assert_eq!(nano_banana.cost_nanos, 35_100_000);

        let helium = estimate(
            "gemini-helium-xhigh",
            ApiUsage {
                input: 100_000,
                cache_read: 50_000,
                output: 2_000,
                ..Default::default()
            },
        );
        assert_eq!(helium.unpriced_tokens, 0);
        // 100k * 1500 + 50k * 75 + 2k * 7500 = 168_750_000 ($0.16875)
        assert_eq!(helium.cost_nanos, 168_750_000);
        assert_eq!(
            estimate(
                "google/gemini-helium",
                ApiUsage {
                    input: 10_000,
                    output: 1_000,
                    ..Default::default()
                },
            )
            .cost_nanos,
            22_500_000
        );

        let flash = estimate(
            "gemini-3.8-flash-high",
            ApiUsage {
                input: 100_000,
                output: 10_000,
                ..Default::default()
            },
        );
        assert_eq!(flash.cost_nanos, 112_500_000);

        let mut pro = ApiUsage {
            input: 200_000,
            output: 1_000,
            ..Default::default()
        };
        assert_eq!(
            estimate("gemini-3.1-pro-preview", pro).cost_nanos,
            412_000_000
        );
        pro.input += 1;
        assert_eq!(
            estimate("gemini-pro-agent", pro).cost_nanos,
            818_004_000
        );
    }

    #[test]
    fn codex_models_and_service_tiers_price_per_openai_list_rates() {
        let usage = ApiUsage {
            input: 100_000,
            cache_read: 50_000,
            cache_write: 10_000,
            output: 2_000,
            ..Default::default()
        };
        // gpt-5.3-codex Standard: 100k*1750 + 50k*175 + 10k*2187 + 2k*14000 = 233_620_000
        assert_eq!(
            estimate("gpt-5.3-codex", usage).cost_nanos,
            233_620_000
        );
        // gpt-5.3-codex Fast (2x): 100k*3500 + 50k*350 + 10k*4375 + 2k*28000 = 467_250_000
        assert_eq!(
            estimate_with_tier("gpt-5.3-codex", ServiceTier::Fast, usage).cost_nanos,
            467_250_000
        );
        // chat-latest: 100k*5000 + 50k*500 + 10k*6250 + 2k*30000 = 647_500_000
        assert_eq!(
            estimate("chat-latest", usage).cost_nanos,
            647_500_000
        );
        // gpt-6-cyber short & long context
        let mut cyber = ApiUsage {
            input: 272_000,
            output: 1_000,
            ..Default::default()
        };
        assert_eq!(estimate("gpt-6-cyber", cyber).cost_nanos, 5_540_000_000);
        cyber.input += 1;
        assert_eq!(estimate("gpt-6-cyber", cyber).cost_nanos, 11_030_040_000);
        assert_eq!(
            estimate(
                "gpt-5.6-cyber",
                ApiUsage {
                    input: 10_000,
                    output: 1_000,
                    ..Default::default()
                }
            )
            .cost_nanos,
            200_000_000
        );

        // Service tiers on flagship GPT-6 / GPT-5.5 models
        let base = ApiUsage {
            input: 10_000,
            cache_read: 10_000,
            cache_write: 10_000,
            output: 1_000,
            ..Default::default()
        };
        // gpt-6.3-astra Standard: 10k*8000 + 10k*400 + 10k*10000 + 1k*40000 = 224_000_000
        assert_eq!(estimate("gpt-6.3-astra", base).cost_nanos, 224_000_000);
        // Fast (2x): 448_000_000
        assert_eq!(
            estimate_with_tier("gpt-6.3-astra", ServiceTier::Fast, base).cost_nanos,
            448_000_000
        );
        // gpt-6.3-astra does not support Flex (stays Standard)
        assert_eq!(
            estimate_with_tier("gpt-6.3-astra", ServiceTier::Flex, base).cost_nanos,
            224_000_000
        );
        // gpt-6.2-astra Ultrafast (3x promo): 672_000_000
        assert_eq!(
            estimate_with_tier("gpt-6.2-astra", ServiceTier::Ultrafast, base).cost_nanos,
            672_000_000
        );
        // gpt-6-astra Ultrafast (6x): 10k*60000 + 10k*6000 + 10k*75000 + 1k*300000 = 1_710_000_000
        assert_eq!(
            estimate_with_tier("gpt-6-astra", ServiceTier::Ultrafast, base).cost_nanos,
            1_710_000_000
        );
        // gpt-6-astra Flex (0.5x): 10k*5000 + 10k*500 + 10k*6250 + 1k*25000 = 142_500_000
        assert_eq!(
            estimate_with_tier("gpt-6-astra", ServiceTier::Flex, base).cost_nanos,
            142_500_000
        );
        // gpt-5.5 Fast (2.5x short context): 10k*12500 + 10k*1250 + 10k*15625 + 1k*75000 = 368_750_000
        assert_eq!(
            estimate_with_tier("gpt-5.5", ServiceTier::Fast, base).cost_nanos,
            368_750_000
        );
        assert_eq!(ServiceTier::parse(Some("priority")), ServiceTier::Fast);
        assert_eq!(ServiceTier::parse(Some("fast")), ServiceTier::Fast);
        assert_eq!(ServiceTier::parse(Some("ultrafast")), ServiceTier::Ultrafast);
        assert_eq!(ServiceTier::parse(Some("flex")), ServiceTier::Flex);
        assert_eq!(ServiceTier::parse(Some("default")), ServiceTier::Standard);
        assert_eq!(ServiceTier::parse(None), ServiceTier::Standard);
    }

    #[test]
    fn dynamic_catalog_prices_unknown_models_while_built_in_rates_take_precedence() {
        let mut dynamic = BTreeMap::new();
        // Attempt to override built-in gemini-2.5-pro with a bogus rate
        dynamic.insert(
            "gemini-2.5-pro".to_owned(),
            catalog::ModelRate {
                input_nanos: 99_999,
                cache_read_nanos: 99_999,
                cache_write_nanos: None,
                output_nanos: 99_999,
                context_tiers: vec![],
            },
        );
        // Brand-new model with context tier and explicit cache_write
        dynamic.insert(
            "grok-4.7".to_owned(),
            catalog::ModelRate {
                input_nanos: 2000,
                cache_read_nanos: 500,
                cache_write_nanos: None,
                output_nanos: 6000,
                context_tiers: vec![catalog::RateTier {
                    min_prompt_tokens: 200_000,
                    input_nanos: 4000,
                    cache_read_nanos: 1000,
                    cache_write_nanos: None,
                    output_nanos: 12000,
                }],
            },
        );
        // Dashed ID matched from dotted model name
        dynamic.insert(
            "claude-nova-6-0".to_owned(),
            catalog::ModelRate {
                input_nanos: 3000,
                cache_read_nanos: 150,
                cache_write_nanos: Some(4000),
                output_nanos: 15000,
                context_tiers: vec![],
            },
        );

        let base = ApiUsage {
            input: 10_000,
            output: 1_000,
            ..Default::default()
        };
        // Built-in gemini-2.5-pro ($1.25/$10) wins over dynamic catalog
        assert_eq!(
            estimate_with_catalog("gemini-2.5-pro", ServiceTier::Standard, base, &dynamic)
                .cost_nanos,
            22_500_000
        );

        // Unknown grok-4.7 priced via dynamic catalog (short & long context)
        let mut grok = ApiUsage {
            input: 200_000,
            output: 1_000,
            ..Default::default()
        };
        assert_eq!(
            estimate_with_catalog("xai/grok-4.7-high", ServiceTier::Standard, grok, &dynamic)
                .cost_nanos,
            406_000_000
        );
        grok.input += 1;
        assert_eq!(
            estimate_with_catalog("grok-4.7", ServiceTier::Standard, grok, &dynamic).cost_nanos,
            812_004_000
        );

        // Dot-to-dash fallback + explicit cache_write
        let nova = estimate_with_catalog(
            "anthropic/claude-nova-6.0",
            ServiceTier::Standard,
            ApiUsage {
                input: 10_000,
                cache_read: 10_000,
                cache_write: 10_000,
                output: 1_000,
                ..Default::default()
            },
            &dynamic,
        );
        assert_eq!(nova.unpriced_tokens, 0);
        // 10k*3000 + 10k*150 + 10k*4000 + 1k*15000 = 86_500_000
        assert_eq!(nova.cost_nanos, 86_500_000);
    }

    #[test]
    fn install_catalog_rates_feeds_global_estimate_fallback() {
        let mut rates = BTreeMap::new();
        rates.insert(
            "sentinel-dynamic-model-v1".to_owned(),
            catalog::ModelRate {
                input_nanos: 1000,
                cache_read_nanos: 100,
                cache_write_nanos: None,
                output_nanos: 5000,
                context_tiers: vec![],
            },
        );
        install_catalog_rates(rates);
        assert!(catalog_rate_count() >= 1);
        let estimated = estimate(
            "sentinel-dynamic-model-v1-high",
            ApiUsage {
                input: 10_000,
                output: 1_000,
                ..Default::default()
            },
        );
        assert_eq!(estimated.unpriced_tokens, 0);
        assert_eq!(estimated.cost_nanos, 15_000_000);
    }

    #[test]
    fn claude_5_6_models_price_at_flat_list_rates() {
        let usage = ApiUsage {
            input: 100_000,
            cache_read: 50_000,
            cache_write: 10_000,
            output: 2_000,
            ..Default::default()
        };
        // Opus 5.6 ($4/$0.20/$5/$20): 100k*4000 + 50k*200 + 10k*5000 + 2k*20000 = 500_000_000
        let opus = estimate("claude-opus-5-6", usage);
        assert_eq!(opus.unpriced_tokens, 0);
        assert_eq!(opus.cost_nanos, 500_000_000);
        assert_eq!(estimate("claude-opus-5-6[1m]", usage).cost_nanos, 500_000_000);

        // Sonnet 5.6 ($2/$0.10/$2.50/$10): 100k*2000 + 50k*100 + 10k*2500 + 2k*10000 = 250_000_000
        let sonnet = estimate("claude-sonnet-5-6", usage);
        assert_eq!(sonnet.unpriced_tokens, 0);
        assert_eq!(sonnet.cost_nanos, 250_000_000);
        assert_eq!(estimate("claude-sonnet-5-6[1m]", usage).cost_nanos, 250_000_000);
    }
}
