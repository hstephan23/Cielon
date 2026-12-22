import { describe, expect, it, vi } from "vitest";
import type { FetchFn } from "./types";
import { CLAUDE_USAGE_URL, fetchUsage, hasUsage } from "./usage";

const NOW = Date.parse("2026-12-22T12:00:00Z");
const HOUR = 60 * 60_000;
const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

describe("vault usage probes", () => {
  it("disables unofficial Codex usage scraping and never calls chatgpt.com/backend-api/wham/usage", async () => {
    const fetchFn = vi.fn<FetchFn>(async () => {
      throw new Error("must not call upstream for codex usage");
    });
    expect(hasUsage("codex")).toBe(false);
    expect(
      await fetchUsage("codex", { accessToken: "codex-at", accountId: "acct-1", expiresAt: NOW + HOUR }, fetchFn)
    ).toEqual({ kind: "unsupported" });
    expect(fetchFn).not.toHaveBeenCalled();
  });

  it("reads authorized Claude OAuth usage from api.anthropic.com", async () => {
    const fetchFn = vi.fn<FetchFn>(async () => json(200, { five_hour: { utilization: 25 } }));
    expect(hasUsage("claude")).toBe(true);
    expect(await fetchUsage("claude", { accessToken: "sk-ant-oat01-test", expiresAt: NOW + HOUR }, fetchFn)).toEqual({
      kind: "ok",
      body: { five_hour: { utilization: 25 } }
    });
    expect(fetchFn).toHaveBeenCalledTimes(1);
    const [url, init] = fetchFn.mock.calls[0]!;
    expect(url).toBe(CLAUDE_USAGE_URL);
    const headers = new Headers(init?.headers);
    expect(headers.get("authorization")).toBe("Bearer sk-ant-oat01-test");
    expect(headers.get("anthropic-beta")).toBe("oauth-2025-04-20");

    const denied = vi.fn<FetchFn>(async () => json(403, { error: "forbidden" }));
    expect(await fetchUsage("claude", { accessToken: "sk-ant-oat01-test", expiresAt: NOW + HOUR }, denied)).toEqual({
      kind: "failed",
      reason: "usage isn't available for this login (HTTP 403)"
    });
  });

  it("keeps custom anthropic-key gateway usage working while returning unsupported for direct keys", async () => {
    const directFetch = vi.fn<FetchFn>(async () => {
      throw new Error("must not fetch for direct key");
    });
    expect(hasUsage("anthropic-key")).toBe(true);
    expect(await fetchUsage("anthropic-key", { accessToken: "sk-ant-api03-key", expiresAt: NOW + HOUR }, directFetch)).toEqual({
      kind: "ok",
      body: { supported: false }
    });
    expect(directFetch).not.toHaveBeenCalled();

    const gatewayFetch = vi.fn<FetchFn>(async () =>
      json(200, {
        schema: "zeron.claude-usage.v1",
        active_key: "Key 1",
        extraIgnored: true,
        keys: [{ label: "Key 1", starting_credit_usd: 100, estimated_remaining_usd: 80, month: { requests: 7 } }]
      })
    );
    expect(
      await fetchUsage(
        "anthropic-key",
        { accessToken: "gw-secret", expiresAt: NOW + HOUR, settings: { baseUrl: "https://gateway.example/claude" } },
        gatewayFetch
      )
    ).toEqual({
      kind: "ok",
      body: {
        schema: "zeron.claude-usage.v1",
        active_key: "Key 1",
        keys: [{ label: "Key 1", starting_credit_usd: 100, estimated_remaining_usd: 80, month: { requests: 7 } }]
      }
    });
    expect(gatewayFetch).toHaveBeenCalledTimes(1);
    expect(gatewayFetch.mock.calls[0]![0]).toBe("https://gateway.example/claude/usage");
  });
});
