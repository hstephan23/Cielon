import { describe, expect, it } from "vitest";
import { estimateLlmCostUsd, getModelPricing, type ModelPricingRate } from "../../src/pr-review-cost";

describe("pr-review-cost pricing parity with crates/harness/src/api_usage.rs", () => {
  const cases: readonly [string, ModelPricingRate][] = [
    ["gpt-6.3-astra", { inputPer1M: 8.0, cachedInputPer1M: 0.4, outputPer1M: 40.0 }],
    ["gpt-6.2-astra", { inputPer1M: 8.0, cachedInputPer1M: 0.4, outputPer1M: 40.0 }],
    ["gpt-6-astra", { inputPer1M: 10.0, cachedInputPer1M: 1.0, outputPer1M: 50.0 }],
    ["gpt-6-cyber", { inputPer1M: 20.0, cachedInputPer1M: 2.0, outputPer1M: 100.0 }],
    ["gpt-6.2-sol", { inputPer1M: 2.0, cachedInputPer1M: 0.1, outputPer1M: 10.0 }],
    ["gpt-6.1-sol", { inputPer1M: 2.0, cachedInputPer1M: 0.1, outputPer1M: 10.0 }],
    ["gpt-6-sol", { inputPer1M: 2.0, cachedInputPer1M: 0.2, outputPer1M: 10.0 }],
    ["gpt-6.1-terra", { inputPer1M: 1.0, cachedInputPer1M: 0.05, outputPer1M: 5.0 }],
    ["gpt-6-luna", { inputPer1M: 0.1, cachedInputPer1M: 0.01, outputPer1M: 0.5 }],
    ["gpt-5.6-cyber", { inputPer1M: 12.5, cachedInputPer1M: 1.25, outputPer1M: 75.0 }],
    ["gpt-5.6-sol", { inputPer1M: 5.0, cachedInputPer1M: 0.5, outputPer1M: 30.0 }],
    ["gpt-5.6-terra", { inputPer1M: 2.0, cachedInputPer1M: 0.2, outputPer1M: 12.0 }],
    ["gpt-5.6-luna", { inputPer1M: 0.2, cachedInputPer1M: 0.02, outputPer1M: 1.2 }],
    ["gpt-5.5", { inputPer1M: 5.0, cachedInputPer1M: 0.5, outputPer1M: 30.0 }],
    ["chat-latest", { inputPer1M: 5.0, cachedInputPer1M: 0.5, outputPer1M: 30.0 }],
    ["gpt-5.5-pro", { inputPer1M: 30.0, cachedInputPer1M: 30.0, outputPer1M: 180.0 }],
    ["gpt-5.4-pro", { inputPer1M: 30.0, cachedInputPer1M: 30.0, outputPer1M: 180.0 }],
    ["gpt-5.2-pro", { inputPer1M: 21.0, cachedInputPer1M: 21.0, outputPer1M: 168.0 }],
    ["gpt-5.4", { inputPer1M: 2.5, cachedInputPer1M: 0.25, outputPer1M: 15.0 }],
    ["gpt-5.4-mini", { inputPer1M: 0.75, cachedInputPer1M: 0.075, outputPer1M: 4.5 }],
    ["gpt-5.4-nano", { inputPer1M: 0.2, cachedInputPer1M: 0.02, outputPer1M: 1.25 }],
    ["gpt-5.3-codex", { inputPer1M: 1.75, cachedInputPer1M: 0.175, outputPer1M: 14.0 }],
    ["gpt-5.2", { inputPer1M: 1.75, cachedInputPer1M: 0.175, outputPer1M: 14.0 }],
    ["gpt-5.1", { inputPer1M: 1.25, cachedInputPer1M: 0.125, outputPer1M: 10.0 }],
    ["gpt-4.1", { inputPer1M: 2.0, cachedInputPer1M: 0.5, outputPer1M: 8.0 }],
    ["gpt-4.1-mini", { inputPer1M: 0.4, cachedInputPer1M: 0.1, outputPer1M: 1.6 }],
    ["gpt-4o", { inputPer1M: 2.5, cachedInputPer1M: 1.25, outputPer1M: 10.0 }],
    ["gpt-4o-mini", { inputPer1M: 0.15, cachedInputPer1M: 0.075, outputPer1M: 0.6 }],
    ["o3", { inputPer1M: 2.0, cachedInputPer1M: 0.5, outputPer1M: 8.0 }]
  ];

  it.each(cases)("returns exact api_usage.rs rates for %s", (model, expected) => {
    expect(getModelPricing(model)).toEqual(expected);
  });

  it("strips provider prefixes before matching pricing rules", () => {
    expect(getModelPricing("openai/gpt-5.5")).toEqual({ inputPer1M: 5.0, cachedInputPer1M: 0.5, outputPer1M: 30.0 });
    expect(getModelPricing("openai/gpt-5.1")).toEqual({ inputPer1M: 1.25, cachedInputPer1M: 0.125, outputPer1M: 10.0 });
    expect(getModelPricing("openai/gpt-4o-mini")).toEqual({ inputPer1M: 0.15, cachedInputPer1M: 0.075, outputPer1M: 0.6 });
    expect(getModelPricing("openai/gpt-4.1-mini")).toEqual({ inputPer1M: 0.4, cachedInputPer1M: 0.1, outputPer1M: 1.6 });
    expect(getModelPricing("openai/gpt-6-cyber")).toEqual({ inputPer1M: 20.0, cachedInputPer1M: 2.0, outputPer1M: 100.0 });
    expect(getModelPricing("openrouter/openai/gpt-5.6-cyber")).toEqual({ inputPer1M: 12.5, cachedInputPer1M: 1.25, outputPer1M: 75.0 });
    expect(getModelPricing("openai/gpt-5.5-pro")).toEqual({ inputPer1M: 30.0, cachedInputPer1M: 30.0, outputPer1M: 180.0 });
    expect(getModelPricing("anthropic/gpt-5.4-pro")).toEqual({ inputPer1M: 30.0, cachedInputPer1M: 30.0, outputPer1M: 180.0 });
    expect(getModelPricing("google/gpt-6.3-astra")).toEqual({ inputPer1M: 8.0, cachedInputPer1M: 0.4, outputPer1M: 40.0 });
  });

  it("computes USD cost accurately for cyber, pro, mini, and prefixed models", () => {
    // gpt-6-cyber: 100k uncached ($2.00) + 50k cached ($0.10) + 10k output ($1.00) = $3.10
    expect(
      estimateLlmCostUsd("openai/gpt-6-cyber", {
        inputTokens: 150_000,
        cachedInputTokens: 50_000,
        outputTokens: 10_000
      })
    ).toBe(3.1);

    // gpt-4o-mini: 1M uncached ($0.15) + 1M output ($0.60) = $0.75 (not $5.25 from generic mini!)
    expect(
      estimateLlmCostUsd("gpt-4o-mini", {
        inputTokens: 1_000_000,
        cachedInputTokens: 0,
        outputTokens: 1_000_000
      })
    ).toBe(0.75);

    // gpt-5.5-pro: 100k input ($3.00) + 10k output ($1.80) = $4.80
    expect(
      estimateLlmCostUsd("gpt-5.5-pro", {
        inputTokens: 100_000,
        cachedInputTokens: 0,
        outputTokens: 10_000
      })
    ).toBe(4.8);

    // gpt-5.1: 1M uncached ($1.25) + 0 cached + 100k output ($1.00) = $2.25
    expect(
      estimateLlmCostUsd("gpt-5.1", {
        inputTokens: 1_000_000,
        cachedInputTokens: 0,
        outputTokens: 100_000
      })
    ).toBe(2.25);
  });
});
