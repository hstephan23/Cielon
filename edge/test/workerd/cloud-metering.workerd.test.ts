import { env, runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it } from "vitest";
import { exportMonth, handleAdminRoute, scanOrphans } from "../../src/cloud/billing";
import { CLOUD_INDEX_NAME } from "../../src/cloud/cloud-index";
import {
  addCredits,
  creditsOf,
  dayEnd,
  dayKey,
  dayStart,
  ensureMeteringTables,
  listUsage,
  monthKey,
  recordSandbox,
  upsertUsage
} from "../../src/cloud/metering";
import { cloudAccountName } from "../../src/cloud/policy";
import { GCP_MACHINE_LABEL_KEY, GCP_MANAGED_LABEL_KEY, GCP_MANAGED_LABEL_VALUE } from "../../src/cloud/providers/gcp";
import type { Env } from "../../src/env";
import { boatControl, call, newUser, userBearer, type TestUser } from "./cloud-helpers";
import { GcpFake, clearTestCloudEnv, setTestCloudEnv } from "./provider-fakes";

const ALPHABET = "23456789abcdefghjkmnpqrstuvwxyz";
const boatId = () =>
  `bx_${Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => ALPHABET[b % ALPHABET.length]).join("")}`;
const DAY = 86_400_000;

const deviceStub = (u: TestUser) => env.CLOUD_ACCOUNTS.get(env.CLOUD_ACCOUNTS.idFromName(cloudAccountName(u.orgId, u.userId)));
const index = () => env.CLOUD_INDEX.get(env.CLOUD_INDEX.idFromName(CLOUD_INDEX_NAME));

type DeviceInternals = {
  acct: { orgId?: string; userId?: string; deviceId?: string };
  reconcile(now?: number, full?: boolean): Promise<boolean>;
};

const earlierToday = (ms: number) => Math.max(dayStart(dayKey(Date.now())), Date.now() - ms);

const meteredUser = async (createdAt: number, credits = 0) => {
  const u = newUser("meter");
  const sandboxId = boatId();
  await boatControl("__extra", { id: sandboxId, state: "idle", createdAt: new Date(createdAt).toISOString() });
  await runInDurableObject(deviceStub(u), (instance, state) => {
    const device = instance as unknown as DeviceInternals;
    device.acct.orgId = u.orgId;
    device.acct.userId = u.userId;
    device.acct.deviceId = "cloud-test";
    ensureMeteringTables(state.storage.sql);
    recordSandbox(state.storage.sql, { provider: "boat", sandboxId, type: "default", createdAt, chatId: "chat-metered" });
    if (credits) addCredits(state.storage.sql, { at: createdAt, credits, reason: "test" });
  });
  await index().register({ orgId: u.orgId, userId: u.userId, deviceId: "cloud-test", sandboxes: [{ provider: "boat", sandboxId }] });
  return { u, sandboxId };
};

describe("usage reconciliation", () => {
  it("splits a sandbox into UTC days, closes ended days, and never rewrites a closed row", async () => {
    const now = Date.now();
    const today = dayKey(now);
    const createdAt = dayStart(today) - 2 * DAY - 6 * 60 * 60_000;
    const { u, sandboxId } = await meteredUser(createdAt);
    const stub = deviceStub(u);

    const rows = await runInDurableObject(stub, async (instance, state) => {
      expect(await (instance as unknown as DeviceInternals).reconcile(now, true)).toBe(true);
      return listUsage(state.storage.sql);
    });
    const byDay = new Map(rows.map((r) => [r.day, r]));
    const first = dayKey(createdAt);
    const middle = dayKey(dayEnd(first));
    const yesterday = dayKey(dayStart(today) - 1);
    expect([...byDay.keys()]).toEqual([first, middle, yesterday, today]);
    expect(byDay.get(first)).toMatchObject({ provider: "boat", sandboxId, seconds: 6 * 3600, closed: true });
    expect(byDay.get(middle)).toMatchObject({ seconds: 86_400, closed: true });
    expect(byDay.get(yesterday)!.closed).toBe(now >= dayStart(today) + 60 * 60_000);
    expect(byDay.get(today)!.closed).toBe(false);

    await boatControl("__set", { sandboxId, rate: 2 });
    const later = await runInDurableObject(stub, async (instance, state) => {
      await (instance as unknown as DeviceInternals).reconcile(Date.now(), true);
      return listUsage(state.storage.sql);
    });
    const after = new Map(later.map((r) => [r.day, r]));
    expect(after.get(middle)).toEqual(byDay.get(middle));
    expect(after.get(today)!.seconds).toBeGreaterThanOrEqual(2 * byDay.get(today)!.seconds - 2);
  });

  it("records a failed read without losing the last figure and retries it", async () => {
    const { u, sandboxId } = await meteredUser(earlierToday(60 * 60_000));
    const stub = deviceStub(u);
    const first = await runInDurableObject(stub, async (instance, state) => {
      await (instance as unknown as DeviceInternals).reconcile(Date.now(), true);
      return listUsage(state.storage.sql);
    });
    await boatControl("__fail", { sandboxId, op: "usage", status: 503, code: "http_503" });
    const rows = await runInDurableObject(stub, async (instance, state) => {
      expect(await (instance as unknown as DeviceInternals).reconcile(Date.now(), true)).toBe(false);
      return listUsage(state.storage.sql);
    });
    expect(rows).toHaveLength(1);
    expect(rows[0]!.seconds).toBe(first[0]!.seconds);
    expect(rows[0]!.reconcileError).toContain("http_503");
  });
});

describe("credits", () => {
  type Usage = { from: string; to: string; days: { day: string; credits: number }[]; credits: number; balance: number; available: boolean };

  it("serves the caller's balance and credits per day over a range", async () => {
    const now = Date.now();
    const createdAt = dayStart(dayKey(now)) - DAY;
    const { u } = await meteredUser(createdAt, 5000);
    await runInDurableObject(deviceStub(u), (instance) => (instance as unknown as DeviceInternals).reconcile(now, true));

    const mine = (await (await call("GET", "/cloud/org1/usage", userBearer(u))).json()) as Usage;
    expect(mine.days).toHaveLength(30);
    expect(mine.to).toBe(dayKey(now));
    const yesterday = mine.days.at(-2)!;
    expect(yesterday).toEqual({ day: dayKey(createdAt), credits: 1440 });
    expect(mine.days.slice(0, -2).every((d) => d.credits === 0)).toBe(true);
    expect(mine.credits).toBeGreaterThanOrEqual(1440);
    expect(mine.balance).toBeCloseTo(5000 - mine.credits, 0);

    const range = (await (
      await call("GET", `/cloud/org1/usage?from=${dayKey(createdAt)}&to=${dayKey(createdAt)}`, userBearer(u))
    ).json()) as Usage;
    expect(range.days).toEqual([{ day: dayKey(createdAt), credits: 1440 }]);
    expect(range.credits).toBe(1440);

    const other = (await (await call("GET", "/cloud/org1/usage", userBearer(newUser()))).json()) as Usage;
    expect(other).toMatchObject({ credits: 0, balance: 0 });
    expect((await call("GET", "/cloud/other-org/usage", userBearer(u))).status).toBe(403);
    for (const query of ["?from=2026-13-01", "?from=2026-10-05&to=2026-10-01", "?from=2020-01-01&to=2026-01-01"]) {
      expect((await call("GET", `/cloud/org1/usage${query}`, userBearer(u))).status, query).toBe(400);
    }
    expect((await call("GET", "/cloud/org1/usage", `Bearer runner:${u.userId}@org1:cloud-x`)).status).toBe(403);
  });

  it("operators grant credits with the admin token", async () => {
    const { u } = await meteredUser(Date.now());
    const grant = (body: unknown, token = "test-admin-token") =>
      call("POST", "/admin/cloud/credits", `Bearer ${token}`, body);
    expect((await grant({ orgId: u.orgId, userId: u.userId, credits: 100, reason: "x" }, "wrong")).status).toBe(401);
    expect((await grant({ orgId: u.orgId, userId: u.userId, credits: "100", reason: "x" })).status).toBe(400);
    const reply = await grant({ orgId: u.orgId, userId: u.userId, credits: 250, reason: "beta" });
    expect(reply.status).toBe(200);
    expect(((await reply.json()) as { balance: number }).balance).toBeGreaterThan(249);
  });
});

describe("the credit rate cutover", () => {
  type Usage = { days: { day: string; credits: number }[]; credits: number; balance: number };
  type Internals = { env: Env; billingUsage(month: string, now?: number): { seconds: number; dollars: number } };

  const setRate = (u: TestUser, seconds: string, from: string) =>
    runInDurableObject(deviceStub(u), (instance) => {
      const self = instance as unknown as Internals;
      self.env = { ...self.env, CLOUD_CREDIT_SECONDS: seconds, CLOUD_CREDIT_RATE_FROM: from };
    });
  const usage = async (u: TestUser, from: string, to: string) =>
    (await (await call("GET", `/cloud/org1/usage?from=${from}&to=${to}`, userBearer(u))).json()) as Usage;
  const ranSinceYesterday = async (credits: number) => {
    const now = Date.now();
    const { u } = await meteredUser(dayStart(dayKey(now)) - DAY, credits);
    await runInDurableObject(deviceStub(u), (instance) => (instance as unknown as DeviceInternals).reconcile(now, true));
    const rows = await runInDurableObject(deviceStub(u), (_instance, state) => listUsage(state.storage.sql));
    const today = dayKey(now);
    return { u, today, yesterday: dayKey(dayStart(today) - 1), todaySeconds: rows.find((r) => r.day === today)?.seconds ?? 0 };
  };

  it("leaves usage where it is while the cutover is a placeholder", async () => {
    const { u, today, yesterday, todaySeconds } = await ranSinceYesterday(5000);
    const before = await usage(u, yesterday, today);
    await setRate(u, "30", "SET-AT-DEPLOY");
    const after = await usage(u, yesterday, today);
    expect(after).toEqual(before);
    expect(after.days).toEqual([
      { day: yesterday, credits: 1440 },
      { day: today, credits: creditsOf(todaySeconds, 60) }
    ]);
  });

  it("doesn't move a balance or the operator's figures when deployed ahead of the cutover", async () => {
    const { u, today, yesterday } = await ranSinceYesterday(0);
    const { credits } = await usage(u, yesterday, today);
    await runInDurableObject(deviceStub(u), (_instance, state) =>
      addCredits(state.storage.sql, { at: Date.now(), credits: credits + 100, reason: "test" })
    );
    const month = monthKey(Date.now());
    const figures = () =>
      runInDurableObject(deviceStub(u), (instance) => {
        const { seconds, dollars } = (instance as unknown as Internals).billingUsage(month);
        return { seconds, dollars };
      });
    const before = { usage: await usage(u, yesterday, today), figures: await figures() };
    expect(before.usage.balance).toBeCloseTo(100, 1);

    await setRate(u, "30", dayKey(dayEnd(today)));
    expect(await usage(u, yesterday, today)).toEqual(before.usage);
    expect(await figures()).toEqual(before.figures);
    await runInDurableObject(deviceStub(u), (instance) => (instance as unknown as DeviceInternals).reconcile(Date.now(), true));
    expect((await usage(u, yesterday, today)).balance).toBeGreaterThan(0);
  });

  it("charges a machine running across the cutover by day, from the provider's meter", async () => {
    const { u, today, yesterday, todaySeconds } = await ranSinceYesterday(10_000);
    await setRate(u, "30", today);
    const reply = await usage(u, yesterday, today);
    expect(reply.days).toEqual([
      { day: yesterday, credits: 1440 },
      { day: today, credits: creditsOf(todaySeconds, 30) }
    ]);
    expect(reply.balance).toBeCloseTo(10_000 - 1440 - creditsOf(todaySeconds, 30), 1);
  });
});

describe("operator export", () => {
  const admin = (token?: string, query = "") =>
    call("GET", `/admin/cloud/usage${query}`, token === undefined ? undefined : `Bearer ${token}`);

  it("requires the admin token and returns every user's rows, also as CSV", async () => {
    const { u, sandboxId } = await meteredUser(earlierToday(60 * 60_000));
    await runInDurableObject(deviceStub(u), (instance) => (instance as unknown as DeviceInternals).reconcile(Date.now(), true));

    expect((await admin()).status).toBe(401);
    expect((await admin("wrong-token")).status).toBe(401);
    expect((await call("GET", "/admin/cloud/usage?token=test-admin-token")).status).toBe(401);
    const reply = await admin("test-admin-token");
    expect(reply.status).toBe(200);
    const data = (await reply.json()) as {
      month: string; users: { userId: string; sandboxes: { provider: string; sandboxId: string }[] }[]; totals: { users: number };
    };
    const row = data.users.find((x) => x.userId === u.userId);
    expect(row?.sandboxes).toEqual([expect.objectContaining({ provider: "boat", sandboxId })]);
    expect(data.totals.users).toBeGreaterThanOrEqual(1);

    const csv = await (await admin("test-admin-token", "?format=csv")).text();
    expect(csv.split("\n")[0]).toBe("kind,month,orgId,userId,deviceId,provider,sandboxId,sandboxType,seconds,dollars,running,reconciledAt,closed,note");
    expect(csv).toContain(`user,${data.month},org1,${u.userId},cloud-test,boat,${sandboxId},default,`);
    expect((await admin("test-admin-token", "?month=bogus")).status).toBe(400);
  });

  it("does not exist without ADMIN_TOKEN", async () => {
    const url = new URL("https://edge.test/admin/cloud/usage");
    const reply = await handleAdminRoute(
      new Request(url, { headers: { authorization: "Bearer test-admin-token" } }),
      { ...(env as unknown as Env), ADMIN_TOKEN: undefined },
      url
    );
    expect(reply?.status).toBe(404);
  });

  it("writes a month's export to R2 once every figure is final", async () => {
    const e = env as unknown as Env;
    expect(await exportMonth(e, "2020-01", Date.now())).toBe(true);
    const stored = await env.BLOBS.get("usage/2020-01.json");
    expect(JSON.parse(await stored!.text())).toMatchObject({ month: "2020-01", closed: true });
    expect(await exportMonth(e, "2020-01", Date.now())).toBe(false);
    expect(await exportMonth(e, monthKey(Date.now()), Date.now())).toBe(false);
  });
});

describe("orphans", () => {
  it("flags provider sandboxes no user owns (once they are old enough), and clears them on registration", async () => {
    const stale = boatId();
    const young = boatId();
    await boatControl("__extra", { id: stale, state: "idle", createdAt: new Date(Date.now() - 2 * DAY).toISOString() });
    await boatControl("__extra", { id: young, state: "idle", createdAt: new Date().toISOString() });
    const { sandboxId: owned } = await meteredUser(Date.now() - 2 * DAY);

    const found = await scanOrphans(env as unknown as Env, Date.now());
    expect(found).toContain(`boat/${stale}`);
    expect(found).not.toContain(`boat/${young}`);
    expect(found).not.toContain(`boat/${owned}`);
    expect(await index().orphans()).toEqual(
      expect.arrayContaining([expect.objectContaining({ provider: "boat", sandboxId: stale, state: "ready" })])
    );

    await index().register({ orgId: "org1", userId: "late", sandboxes: [{ provider: "boat", sandboxId: stale }] });
    expect((await index().orphans()).some((o) => o.sandboxId === stale)).toBe(false);
  });
});

describe("GCP interval metering and warm-pool standby clamping", () => {
  let activeGcp: GcpFake | undefined;

  afterEach(() => {
    activeGcp?.dispose();
    activeGcp = undefined;
    clearTestCloudEnv();
  });

  const setupGcpAccount = async (sandboxId: string, createdAt: number) => {
    activeGcp = new GcpFake().install();
    const overrides = await activeGcp.envOverrides();
    setTestCloudEnv(overrides);
    const u = newUser("gcp-meter");
    await runInDurableObject(deviceStub(u), (instance, state) => {
      const device = instance as unknown as DeviceInternals & { env: Env };
      device.env = { ...device.env, ...overrides };
      device.acct.orgId = u.orgId;
      device.acct.userId = u.userId;
      device.acct.deviceId = "cloud-gcp-test";
      ensureMeteringTables(state.storage.sql);
      recordSandbox(state.storage.sql, {
        provider: "gcp",
        sandboxId,
        type: "default",
        createdAt,
        chatId: "chat-gcp-meter"
      });
    });
    return { u, gcp: activeGcp };
  };

  it("accumulates same-day runs (6h -> sleep -> wake 5m = 6h5m) instead of overwriting prior run", async () => {
    const day1 = dayKey(Date.now() + 30 * DAY);
    const t0 = Date.parse(`${day1}T02:00:00Z`);
    const tStop1 = Date.parse(`${day1}T08:00:00Z`);
    const tWake2 = Date.parse(`${day1}T14:00:00Z`);
    const tStop2 = Date.parse(`${day1}T14:05:00Z`);
    const sandboxId = "cielon-sbx-multirun-1";
    const { u, gcp } = await setupGcpAccount(sandboxId, t0);

    // Run 1: ran 6h (02:00 - 08:00) and stopped
    gcp.instances.set(sandboxId, {
      name: sandboxId,
      status: "TERMINATED",
      machineType: `zones/${gcp.zone}/machineTypes/e2-standard-4`,
      creationTimestamp: new Date(t0).toISOString(),
      lastStartTimestamp: new Date(t0).toISOString(),
      lastStopTimestamp: new Date(tStop1).toISOString(),
      labels: { [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE, [GCP_MACHINE_LABEL_KEY]: "default" },
      labelFingerprint: "lfp-1",
      metadata: { fingerprint: "mfp-1", items: [] },
      deleted: false,
      slowStops: 0,
      stallResumes: 0,
      stuck: false
    });

    const afterRun1 = await runInDurableObject(deviceStub(u), async (instance, state) => {
      await (instance as unknown as DeviceInternals).reconcile(tStop1 + 60_000, true);
      await state.storage.deleteAlarm();
      return listUsage(state.storage.sql);
    });
    expect(afterRun1).toHaveLength(1);
    expect(afterRun1[0]).toMatchObject({ day: day1, seconds: 6 * 3600, closed: false });

    // Run 2: woke same day at 14:00 and stopped after 5m at 14:05
    const inst = gcp.instances.get(sandboxId)!;
    inst.lastStartTimestamp = new Date(tWake2).toISOString();
    inst.lastStopTimestamp = new Date(tStop2).toISOString();

    const afterRun2 = await runInDurableObject(deviceStub(u), async (instance, state) => {
      await (instance as unknown as DeviceInternals).reconcile(tStop2 + 60_000, true);
      await state.storage.deleteAlarm();
      return listUsage(state.storage.sql);
    });
    expect(afterRun2).toHaveLength(1);
    expect(afterRun2[0]!.seconds).toBe(6 * 3600 + 5 * 60);
    expect(afterRun2[0]!.dollars).toBeCloseTo(0.804 + 0.0112, 4);
  });

  it("preserves Day 1 full usage on close when the VM wakes at 00:10 UTC on Day 2", async () => {
    const day1 = dayKey(Date.now() + 30 * DAY);
    const day2 = dayKey(Date.now() + 31 * DAY);
    const t0 = Date.parse(`${day1}T16:00:00Z`);
    const tStop1 = Date.parse(`${day1}T22:00:00Z`);
    const tWakeDay2 = Date.parse(`${day2}T00:10:00Z`);
    const tStopDay2 = Date.parse(`${day2}T00:40:00Z`);
    const tCloseDay1 = Date.parse(`${day2}T01:05:00Z`);
    const sandboxId = "cielon-sbx-crossday-1";
    const { u, gcp } = await setupGcpAccount(sandboxId, t0);

    // Day 1: ran 6h (16:00 - 22:00) and stopped
    gcp.instances.set(sandboxId, {
      name: sandboxId,
      status: "TERMINATED",
      machineType: `zones/${gcp.zone}/machineTypes/e2-standard-4`,
      creationTimestamp: new Date(t0).toISOString(),
      lastStartTimestamp: new Date(t0).toISOString(),
      lastStopTimestamp: new Date(tStop1).toISOString(),
      labels: { [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE, [GCP_MACHINE_LABEL_KEY]: "default" },
      labelFingerprint: "lfp-1",
      metadata: { fingerprint: "mfp-1", items: [] },
      deleted: false,
      slowStops: 0,
      stallResumes: 0,
      stuck: false
    });

    await runInDurableObject(deviceStub(u), async (instance, state) => {
      await (instance as unknown as DeviceInternals).reconcile(tStop1 + 60_000, true);
      await state.storage.deleteAlarm();
    });

    // Day 2: woke at 00:10 UTC and ran 30m -> reconcile past Day 1 close grace (01:05 UTC)
    const inst = gcp.instances.get(sandboxId)!;
    inst.lastStartTimestamp = new Date(tWakeDay2).toISOString();
    inst.lastStopTimestamp = new Date(tStopDay2).toISOString();

    const rows = await runInDurableObject(deviceStub(u), async (instance, state) => {
      await (instance as unknown as DeviceInternals).reconcile(tCloseDay1, true);
      await state.storage.deleteAlarm();
      return listUsage(state.storage.sql);
    });
    const byDay = new Map(rows.map((r) => [r.day, r]));
    // Day 1 MUST keep its full 6h (21600s) and close cleanly instead of zeroing!
    expect(byDay.get(day1)).toMatchObject({ seconds: 6 * 3600, closed: true });
    expect(byDay.get(day1)!.dollars).toBeCloseTo(0.804, 4);
    // Day 2 records the 30m run cleanly
    expect(byDay.get(day2)).toMatchObject({ seconds: 30 * 60, closed: false });
  });

  it("bills only post-claim time for a warm-standby VM created at 02:00 UTC and claimed at 14:00 UTC", async () => {
    const day = dayKey(Date.now() + 30 * DAY);
    const standbyCreatedAt = Date.parse(`${day}T02:00:00Z`);
    const claimedAt = Date.parse(`${day}T14:00:00Z`);
    const stoppedAt = Date.parse(`${day}T15:00:00Z`);
    const sandboxId = "cielon-pool-claimed-1";
    const { u, gcp } = await setupGcpAccount(sandboxId, claimedAt);

    gcp.instances.set(sandboxId, {
      name: sandboxId,
      status: "TERMINATED",
      machineType: `zones/${gcp.zone}/machineTypes/e2-standard-4`,
      creationTimestamp: new Date(standbyCreatedAt).toISOString(),
      lastStartTimestamp: new Date(standbyCreatedAt).toISOString(),
      lastStopTimestamp: new Date(stoppedAt).toISOString(),
      labels: { [GCP_MANAGED_LABEL_KEY]: GCP_MANAGED_LABEL_VALUE, [GCP_MACHINE_LABEL_KEY]: "default" },
      labelFingerprint: "lfp-1",
      metadata: { fingerprint: "mfp-1", items: [] },
      deleted: false,
      slowStops: 0,
      stallResumes: 0,
      stuck: false
    });

    const rows = await runInDurableObject(deviceStub(u), async (instance, state) => {
      await (instance as unknown as DeviceInternals).reconcile(stoppedAt + 60_000, true);
      await state.storage.deleteAlarm();
      return listUsage(state.storage.sql);
    });
    expect(rows).toHaveLength(1);
    expect(rows[0]!.seconds).toBe(3600);
    expect(rows[0]!.dollars).toBeCloseTo(0.134, 4);
  });

  it("preserves pre-migration usage_days totals when usage_intervals starts empty", async () => {
    const day = "2026-12-20";
    const tRun1 = Date.parse(`${day}T08:00:00Z`);
    const tWake2 = Date.parse(`${day}T14:00:00Z`);
    const tNow = Date.parse(`${day}T14:05:00Z`);
    const u = newUser("gcp-pre-mig");

    const rows = await runInDurableObject(deviceStub(u), (_instance, state) => {
      const sql = state.storage.sql;
      ensureMeteringTables(sql);
      // Pre-migration cumulative write (no usage_intervals rows exist)
      upsertUsage(sql, {
        day,
        provider: "gcp",
        sandboxId: "cielon-sbx-legacy",
        sandboxType: "default",
        seconds: 21_600,
        dollars: 0.804,
        running: false,
        reconciledAt: tRun1,
        closed: false
      });
      // New interval wake after upgrade
      upsertUsage(
        sql,
        {
          day,
          provider: "gcp",
          sandboxId: "cielon-sbx-legacy",
          sandboxType: "default",
          seconds: 300,
          dollars: 0.0112,
          running: true,
          reconciledAt: tNow,
          closed: false
        },
        tWake2
      );
      return listUsage(sql);
    });
    expect(rows).toHaveLength(1);
    expect(rows[0]!.seconds).toBe(21_900);
    expect(rows[0]!.dollars).toBeCloseTo(0.8152, 4);
  });
});
