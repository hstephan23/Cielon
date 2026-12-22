import { afterEach, describe, expect, it, vi } from "vitest";
import { StripeError, cancelSubscription, type StripeEnv } from "../../src/cloud/stripe";

const baseEnv: StripeEnv = {
  STRIPE_SECRET_KEY: "sk_test_cancel"
};

describe("cancelSubscription", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("returns false without calling fetch when STRIPE_SECRET_KEY is unset", async () => {
    const fetchSpy = vi.fn();
    vi.stubGlobal("fetch", fetchSpy);
    expect(await cancelSubscription({}, "sub_123")).toBe(false);
    expect(await cancelSubscription({ STRIPE_SECRET_KEY: "" }, "sub_123")).toBe(false);
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("sends DELETE /v1/subscriptions/:id with bearer auth and returns true on 200", async () => {
    const calls: { url: string; init?: RequestInit }[] = [];
    vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
      calls.push({ url, init });
      return new Response(JSON.stringify({ id: "sub_123", status: "canceled" }), { status: 200 });
    });

    expect(await cancelSubscription(baseEnv, "sub_123")).toBe(true);
    expect(
      await cancelSubscription(
        { ...baseEnv, STRIPE_API_URL: "https://stripe.example.test///" },
        "sub/with space"
      )
    ).toBe(true);

    expect(calls).toHaveLength(2);
    expect(calls[0]!.url).toBe("https://api.stripe.com/v1/subscriptions/sub_123");
    expect(calls[0]!.init?.method).toBe("DELETE");
    expect((calls[0]!.init?.headers as Record<string, string>).authorization).toBe("Bearer sk_test_cancel");
    expect(calls[1]!.url).toBe("https://stripe.example.test/v1/subscriptions/sub%2Fwith%20space");
  });

  it("treats 404 as already canceled and returns true", async () => {
    vi.stubGlobal("fetch", async () =>
      new Response(JSON.stringify({ error: { message: "No such subscription: 'sub_gone'" } }), { status: 404 })
    );
    expect(await cancelSubscription(baseEnv, "sub_gone")).toBe(true);
  });

  it("throws StripeError on 5xx / transient failures so Workflow retries work", async () => {
    vi.stubGlobal("fetch", async () =>
      new Response(JSON.stringify({ error: { message: "Stripe backend unavailable" } }), { status: 503 })
    );
    await expect(cancelSubscription(baseEnv, "sub_retry")).rejects.toMatchObject({
      name: "Error",
      message: "Stripe backend unavailable",
      status: 502
    });
    await expect(cancelSubscription(baseEnv, "sub_retry")).rejects.toBeInstanceOf(StripeError);

    vi.stubGlobal("fetch", async () => new Response("internal error", { status: 500 }));
    await expect(cancelSubscription(baseEnv, "sub_500")).rejects.toMatchObject({
      message: "Stripe answered 500",
      status: 502
    });

    vi.stubGlobal("fetch", async () => new Response(JSON.stringify({ error: { message: "rate limited" } }), { status: 429 }));
    await expect(cancelSubscription(baseEnv, "sub_429")).rejects.toMatchObject({
      message: "rate limited",
      status: 502
    });
  });

  it("throws StripeError with status 400 on non-404 4xx errors", async () => {
    vi.stubGlobal("fetch", async () =>
      new Response(JSON.stringify({ error: { message: "Invalid API Key" } }), { status: 401 })
    );
    await expect(cancelSubscription(baseEnv, "sub_auth")).rejects.toMatchObject({
      message: "Invalid API Key",
      status: 400
    });
  });
});
