import { env } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import type { Env } from "../../src/env";

const typedEnv = env as unknown as Env;

describe("CloudPool Durable Object", () => {
  it("stays disabled and returns null on claim when CLOUD_POOL_SIZE is unset/0", async () => {
    const ns = typedEnv.CLOUD_POOL!;
    const pool = ns.get(ns.idFromName("pool1"));
    const st = await pool.status();
    expect(st).toEqual({
      enabled: false,
      target: 0,
      mode: "running",
      machine: "default",
      ready: 0,
      suspended: 0,
      booting: 0,
      suspending: 0
    });
    const claimed = await pool.claim("default", {});
    expect(claimed).toBeNull();
    const reconciled = await pool.reconcile();
    expect(reconciled.created).toBe(0);
    expect(reconciled.reaped).toBe(0);
  });
});
