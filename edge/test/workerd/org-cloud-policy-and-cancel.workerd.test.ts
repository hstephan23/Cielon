import { SELF, env, introspectWorkflow, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { destroyCloud, destroyOrgCloud } from "../../src/account-purge";
import { addCredits, ensureMeteringTables } from "../../src/cloud/metering";
import type { OrgCloudAccount } from "../../src/cloud/org-cloud-account";
import { cloudAccountName, orgCloudAccountName } from "../../src/cloud/policy";
import { signPayload } from "../../src/cloud/stripe";
import type { Env } from "../../src/env";
import { MAX_LIVE_STEP_UPS, STEP_UP_TTL_MS, newStepUpToken, stepUpHash } from "../../src/step-up";
import { signWorkOsPayload } from "../../src/user-directory";
import { enroll, enrollCodeFor, REPO, runnerKey, runnerToken } from "./cloud-helpers";

const WORKOS_SECRET = "workos_whsec_test";
const STRIPE_SECRET = "whsec_test_fake";
const edgeEnv = { ...(env as unknown as Env), WORKOS_API_KEY: "sk_test" };
const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 10)}`;

const orgStub = (orgId: string) =>
  env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId)));

const personalStub = (orgId: string, userId: string) =>
  env.CLOUD_ACCOUNTS.get(env.CLOUD_ACCOUNTS.idFromName(cloudAccountName(orgId, userId)));

const api = (method: string, path: string, token?: string, body?: unknown, headers: Record<string, string> = {}) =>
  SELF.fetch(`https://edge.test${path}`, {
    method,
    headers: {
      ...(token ? { authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}` } : {}),
      ...(body !== undefined ? { "content-type": "application/json" } : {}),
      ...headers
    },
    ...(body !== undefined ? { body: JSON.stringify(body) } : {})
  });

const workosControl = (path: "__users" | "__memberships" | "__orgs", body: unknown) =>
  fetch(`https://api.workos.com/${path}`, { method: "POST", body: JSON.stringify(body) }).then(
    (r) => r.json() as Promise<Record<string, string>>
  );

const workosWebhook = async (event: string, data: Record<string, unknown>) => {
  const payload = JSON.stringify({
    id: `evt_${crypto.randomUUID()}`,
    event,
    data,
    created_at: new Date().toISOString()
  });
  const t = Date.now();
  const v1 = await signWorkOsPayload(WORKOS_SECRET, t, payload);
  const res = await SELF.fetch("https://edge.test/workos/webhook", {
    method: "POST",
    headers: { "content-type": "application/json", "workos-signature": `t=${t}, v1=${v1}` },
    body: payload
  });
  expect(res.status).toBe(200);
  await res.body?.cancel();
};

const seedOrg = async (
  orgId: string,
  orgName: string,
  members: ReadonlyArray<{ readonly userId: string; readonly role: "admin" | "member" }>
) => {
  const stamp = "2026-12-20T10:00:00.000Z";
  await workosControl("__orgs", { id: orgId, name: orgName });
  await workosWebhook("organization.created", {
    object: "organization",
    id: orgId,
    name: orgName,
    external_id: null,
    domains: [],
    created_at: stamp,
    updated_at: stamp
  });
  for (const m of members) {
    await workosControl("__users", { id: m.userId, email: `${m.userId}@example.net`, email_verified: true });
    await workosControl("__memberships", {
      user_id: m.userId,
      organization_id: orgId,
      role: m.role,
      email: `${m.userId}@example.net`,
      organization_name: orgName
    });
    await workosWebhook("organization_membership.created", {
      object: "organization_membership",
      id: `om_${m.userId}_${orgId}`,
      user_id: m.userId,
      organization_id: orgId,
      status: "active",
      role: { slug: m.role },
      created_at: stamp,
      updated_at: stamp
    });
  }
};

const stripeWebhook = async (
  type: string,
  object: Record<string, unknown>,
  created = Math.floor(Date.now() / 1000)
) => {
  const payload = JSON.stringify({
    id: `evt_${crypto.randomUUID()}`,
    type,
    created,
    data: { object }
  });
  const t = Math.floor(Date.now() / 1000);
  const v1 = await signPayload(STRIPE_SECRET, t, payload);
  const res = await SELF.fetch("https://edge.test/stripe/webhook", {
    method: "POST",
    headers: { "content-type": "application/json", "stripe-signature": `t=${t},v1=${v1}` },
    body: payload
  });
  expect(res.status).toBe(200);
  await res.body?.cancel();
};

const stripeCalls = async () =>
  (
    (await (await fetch("https://stripe.test/__calls")).json()) as {
      calls: { method: string; path: string; form: Record<string, string>; authorization: string }[];
    }
  ).calls;

const stripeFail = async (rule: { path: string; method?: string; status: number; message?: string; times?: number }) => {
  const res = await fetch("https://stripe.test/__fail", { method: "POST", body: JSON.stringify(rule) });
  expect(res.status).toBe(200);
  await res.body?.cancel();
};

const issueStepUp = async (userId: string): Promise<string> => {
  const token = newStepUpToken();
  const hash = (await stepUpHash(token))!;
  const dir = env.USER_DIRECTORY!.get(env.USER_DIRECTORY!.idFromName("users1"));
  await dir.issueStepUp(userId, hash, STEP_UP_TTL_MS, MAX_LIVE_STEP_UPS);
  return token;
};

describe("OrgCloudAccount.autoWake policy enforcement", () => {
  it("refuses to auto-wake when policies.orgCloudEnabled is false and wakes once re-enabled", async () => {
    const orgId = newId("org_aw");
    const admin = newId("user_admin");
    const adminTok = `${admin}@${orgId}`;
    await seedOrg(orgId, "AutoWake Org", [{ userId: admin, role: "admin" }]);

    await runInDurableObject(orgStub(orgId), (instance) => {
      const sql = (instance as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      addCredits(sql, { at: Date.now(), credits: 500, reason: "seed" });
    });

    expect((await api("POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);
    const chatId = newId("chat_aw");
    const createdRes = await api("POST", `/cloud/org/${orgId}/sessions`, adminTok, {
      chatId,
      spaceId: "sp1",
      repo: REPO
    });
    expect(createdRes.status).toBe(200);
    const { deviceId } = (await createdRes.json()) as { deviceId: string };

    const code = await enrollCodeFor(deviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: admin }, deviceId, code, key.publicKey)).status).toBe(200);

    const sessionState = async () =>
      (
        (await (await api("GET", `/cloud/org/${orgId}/sessions`, adminTok)).json()) as {
          sessions: { chatId: string; state: string }[];
        }
      ).sessions.find((s) => s.chatId === chatId)?.state;

    await expect.poll(sessionState, { timeout: 15_000, interval: 50 }).toBe("ready");

    expect((await api("POST", `/cloud/org/${orgId}/sessions/${chatId}/sleep`, adminTok, {})).status).toBe(200);
    await expect.poll(sessionState, { timeout: 15_000, interval: 50 }).toBe("sleeping");

    // Admin disables orgCloudEnabled via policy patch.
    expect((await api("PATCH", `/org/${orgId}/policies`, adminTok, { orgCloudEnabled: false })).status).toBe(200);

    // Direct autoWake RPC refuses to wake while orgCloudEnabled === false.
    expect(await orgStub(orgId).autoWake({ orgId, userId: admin }, deviceId, "https://edge.test")).toBe(false);
    expect(await sessionState()).toBe("sleeping");

    // HTTP /device/:id/nudge also does not wake the sleeping Org Cloud sandbox.
    const nudgeRes = await api("POST", `/device/${deviceId}/nudge`, adminTok, { chatId }, { "x-zeron-device-v3": "1" });
    expect(nudgeRes.status).toBe(200);
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(await sessionState()).toBe("sleeping");

    // Even if ORG_ROOMS is temporarily unavailable, the cached orgCloudEnabled === false stays enforced.
    const cachedRefusal = await runInDurableObject(orgStub(orgId), async (instance) => {
      const acct = instance as unknown as OrgCloudAccount & { env: Env };
      const origEnv = acct.env;
      acct.env = new Proxy(origEnv, {
        get(target, prop, receiver) {
          if (prop === "ORG_ROOMS") {
            return {
              idFromName: () => {
                throw new Error("org room unavailable");
              },
              get: () => {
                throw new Error("org room unavailable");
              }
            };
          }
          return Reflect.get(target, prop, receiver);
        }
      });
      try {
        return await acct.autoWake({ orgId, userId: admin }, deviceId, "https://edge.test");
      } finally {
        acct.env = origEnv;
      }
    });
    expect(cachedRefusal).toBe(false);
    expect(await sessionState()).toBe("sleeping");

    // Re-enabling orgCloudEnabled allows autoWake to wake the sleeping session.
    expect((await api("PATCH", `/org/${orgId}/policies`, adminTok, { orgCloudEnabled: true })).status).toBe(200);
    expect(await orgStub(orgId).autoWake({ orgId, userId: admin }, deviceId, "https://edge.test")).toBe(true);
    await expect.poll(sessionState, { timeout: 15_000, interval: 50 }).toBe("starting");

    await runnerToken({ orgId, userId: admin }, deviceId, key);
    await expect.poll(sessionState, { timeout: 15_000, interval: 50 }).toBe("ready");

    expect((await api("DELETE", `/cloud/org/${orgId}/sessions/${chatId}`, adminTok)).status).toBe(200);
  });
});

describe("Stripe subscription cancellation on Org / Account deletion", () => {
  it("cancels an active OrgCloudAccount subscription once during OrgPurgeWorkflow and stays idempotent on retries", async () => {
    const orgId = newId("org_sub");
    const admin = newId("user_admin");
    const adminTok = `${admin}@${orgId}`;
    const subId = `sub_org_${newId("active")}`;
    await seedOrg(orgId, "Sub Purge Corp", [{ userId: admin, role: "admin" }]);

    expect((await api("POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);

    const end = Math.floor((Date.now() + 28 * 86_400_000) / 1000);
    await stripeWebhook("customer.subscription.created", {
      id: subId,
      customer: "cus_org_purge",
      status: "active",
      cancel_at_period_end: false,
      metadata: { orgId, userId: "__org__", scope: "org" },
      items: { data: [{ price: { id: "price_pro" }, current_period_end: end }] }
    });

    const beforeBill = await orgStub(orgId).billingStatus({ orgId, userId: "__org__" }, true);
    expect(beforeBill.ok && beforeBill.value.plan).toMatchObject({ id: "pro", status: "active" });

    // Create a session so OrgPurgeWorkflow exercises real session teardown alongside subscription cancellation.
    const chatId = newId("chat_sub");
    const sessRes = await api("POST", `/cloud/org/${orgId}/sessions`, adminTok, {
      chatId,
      spaceId: "sp1",
      repo: REPO
    });
    expect(sessRes.status).toBe(200);
    const { deviceId } = (await sessRes.json()) as { deviceId: string };
    const code = await enrollCodeFor(deviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: admin }, deviceId, code, key.publicKey)).status).toBe(200);
    await expect
      .poll(
        async () =>
          (
            (await (await api("GET", `/cloud/org/${orgId}/sessions`, adminTok)).json()) as {
              sessions: { chatId: string; state: string }[];
            }
          ).sessions.find((s) => s.chatId === chatId)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    const { handleAuthRoute } = await import("../../src/auth-routes");
    await using orgPurges = await introspectWorkflow(env.ORG_PURGE);
    const delUrl = new URL(`https://edge.test/auth/orgs/${orgId}`);
    const delRes = (await handleAuthRoute(
      new Request(delUrl, {
        method: "DELETE",
        headers: { authorization: `Bearer ${adminTok}`, "content-type": "application/json" },
        body: JSON.stringify({ confirm: "Sub Purge Corp", stepUp: await issueStepUp(admin) })
      }),
      edgeEnv,
      delUrl
    ))!;
    expect(delRes.status).toBe(200);

    const [wf] = await orgPurges.get();
    await wf!.waitForStatus("complete");

    const cancelCalls = (await stripeCalls()).filter(
      (c) => c.method === "DELETE" && c.path === `/v1/subscriptions/${subId}`
    );
    expect(cancelCalls).toHaveLength(1);
    expect(cancelCalls[0]!.authorization).toBe("Bearer sk_test_fake");

    const afterBill = await orgStub(orgId).billingStatus({ orgId, userId: "__org__" }, true);
    expect(afterBill.ok && afterBill.value.plan).toBeUndefined();

    // Repeated purge/retry calls must NOT call Stripe a second time.
    await destroyOrgCloud(edgeEnv, orgId);
    await destroyOrgCloud(edgeEnv, orgId);
    const cancelCallsAfterRetry = (await stripeCalls()).filter(
      (c) => c.method === "DELETE" && c.path === `/v1/subscriptions/${subId}`
    );
    expect(cancelCallsAfterRetry).toHaveLength(1);

    // Late out-of-order subscription.updated webhook must not revive the canceled subscription.
    await stripeWebhook("customer.subscription.updated", {
      id: subId,
      customer: "cus_org_purge",
      status: "active",
      cancel_at_period_end: false,
      metadata: { orgId, userId: "__org__", scope: "org" },
      items: { data: [{ price: { id: "price_pro" }, current_period_end: end }] }
    });
    const afterLateWh = await orgStub(orgId).billingStatus({ orgId, userId: "__org__" }, true);
    expect(afterLateWh.ok && afterLateWh.value.plan).toBeUndefined();
  });

  it("cancels active/past_due subscriptions even when Cloud is already off, retries cleanly on 5xx, and handles personal Cloud purge", async () => {
    const orgId = newId("org_offsub");
    const userId = newId("user_offsub");
    const orgSubId = `sub_off_${newId("pd")}`;
    const personalSubId = `sub_pers_${newId("tr")}`;
    const end = Math.floor((Date.now() + 28 * 86_400_000) / 1000);

    // Seed subscriptions WITHOUT enabling Cloud (acct.state === "off", 0 sessions).
    await stripeWebhook("customer.subscription.created", {
      id: orgSubId,
      customer: "cus_off_org",
      status: "past_due",
      cancel_at_period_end: false,
      metadata: { orgId, userId: "__org__", scope: "org" },
      items: { data: [{ price: { id: "price_base" }, current_period_end: end }] }
    });
    await stripeWebhook("customer.subscription.created", {
      id: personalSubId,
      customer: "cus_off_pers",
      status: "trialing",
      cancel_at_period_end: false,
      metadata: { orgId, userId },
      items: { data: [{ price: { id: "price_max" }, current_period_end: end }] }
    });

    const orgStatus = await orgStub(orgId).status({ orgId, userId: "__org__" });
    expect(orgStatus.ok && orgStatus.value.state).toBe("off");

    // Transient 500 on first DELETE causes destroyOrgCloud to throw (triggering Workflow retry) without marking canceled.
    await stripeFail({ path: `/v1/subscriptions/${orgSubId}`, method: "DELETE", status: 500, message: "transient boom", times: 1 });
    await expect(destroyOrgCloud(edgeEnv, orgId)).rejects.toThrow(/canceling Org Cloud subscription failed: transient boom/);
    const stillSubscribed = await orgStub(orgId).billingStatus({ orgId, userId: "__org__" }, true);
    expect(stillSubscribed.ok && stillSubscribed.value.plan).toMatchObject({ id: "base", status: "past_due" });

    // Retry succeeds and marks canceled; third call is a no-op.
    expect(await destroyOrgCloud(edgeEnv, orgId)).toBe(0);
    expect(await destroyOrgCloud(edgeEnv, orgId)).toBe(0);
    const orgCancels = (await stripeCalls()).filter(
      (c) => c.method === "DELETE" && c.path === `/v1/subscriptions/${orgSubId}`
    );
    expect(orgCancels).toHaveLength(2); // 1 failed 500 + 1 succeeded 200; 3rd call skipped
    const orgAfter = await orgStub(orgId).billingStatus({ orgId, userId: "__org__" }, true);
    expect(orgAfter.ok && orgAfter.value.plan).toBeUndefined();

    // Personal Cloud subscription on an "off" account is also canceled on destroyCloud (even on 404 already-canceled).
    await stripeFail({ path: `/v1/subscriptions/${personalSubId}`, method: "DELETE", status: 404, message: "No such subscription", times: 1 });
    expect(await destroyCloud(edgeEnv, userId, [orgId])).toBe(0);
    expect(await destroyCloud(edgeEnv, userId, [orgId])).toBe(0);
    const persCancels = (await stripeCalls()).filter(
      (c) => c.method === "DELETE" && c.path === `/v1/subscriptions/${personalSubId}`
    );
    expect(persCancels).toHaveLength(1);
    const persAfter = await personalStub(orgId, userId).billingStatus({ orgId, userId }, true);
    expect(persAfter.ok && persAfter.value.plan).toBeUndefined();
  });
});
