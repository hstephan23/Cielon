import { SELF, env, introspectWorkflow, runInDurableObject } from "cloudflare:test";
import { beforeAll, describe, expect, it } from "vitest";
import migrationSql from "../../migrations/0001_errors.sql?raw";
import { dayKey, monthKey } from "../../src/cloud/metering";
import { orgCloudAccountName } from "../../src/cloud/policy";
import { signPayload } from "../../src/cloud/stripe";
import { PREVIEW_CHAT_ID_HEADER, USER_ID_HEADER, type Env } from "../../src/env";
import { orgRoomName } from "../../src/org-policies";
import { signWorkOsPayload } from "../../src/user-directory";
import { boatState, enroll, enrollCodeFor, REPO, runnerKey, runnerToken } from "./cloud-helpers";

const applyErrorMigrations = async (db: D1Database) => {
  const statements: string[] = [];
  let buf = "";
  let inTrigger = false;
  for (const rawLine of migrationSql.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("--")) continue;
    buf += `${rawLine}\n`;
    if (/^CREATE\s+TRIGGER\b/i.test(line)) inTrigger = true;
    if (inTrigger) {
      if (/\bEND;\s*$/i.test(line)) {
        statements.push(buf.trim());
        buf = "";
        inTrigger = false;
      }
    } else if (line.endsWith(";")) {
      statements.push(buf.trim());
      buf = "";
    }
  }
  for (const sql of statements) await db.prepare(sql).run();
};

beforeAll(async () => {
  await applyErrorMigrations(env.ERRORS_DB);
});

const WORKOS_SECRET = "workos_whsec_test";
const STRIPE_SECRET = "whsec_test_fake";
const edgeEnv = { ...(env as unknown as Env), WORKOS_API_KEY: "sk_test" };
const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 10)}`;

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

const stripeWebhook = async (event: Record<string, unknown>) => {
  const payload = JSON.stringify(event);
  const t = Math.floor(Date.now() / 1000);
  const v1 = await signPayload(STRIPE_SECRET, t, payload);
  return SELF.fetch("https://edge.test/stripe/webhook", {
    method: "POST",
    headers: { "content-type": "application/json", "stripe-signature": `t=${t},v1=${v1}` },
    body: payload
  });
};

const workosControl = (path: "__users" | "__memberships" | "__orgs", body: unknown) =>
  fetch(`https://api.workos.com/${path}`, { method: "POST", body: JSON.stringify(body) }).then(
    (r) => r.json() as Promise<Record<string, string>>
  );

const seedDirectoryOrg = async (
  orgId: string,
  members: ReadonlyArray<{ readonly userId: string; readonly role: "admin" | "member"; readonly orgName?: string }>
) => {
  const stamp = "2026-10-01T10:00:00.000Z";
  await workosWebhook("organization.created", {
    object: "organization",
    id: orgId,
    name: members[0]?.orgName ?? `Org ${orgId}`,
    external_id: null,
    domains: [],
    created_at: stamp,
    updated_at: stamp
  });
  for (const m of members) {
    await workosWebhook("user.created", {
      object: "user",
      id: m.userId,
      email: `${m.userId}@example.net`,
      first_name: m.role,
      last_name: "User",
      profile_picture_url: null,
      created_at: stamp,
      updated_at: stamp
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

const jsonOf = async <T = Record<string, unknown>>(res: Response): Promise<{ status: number; body: T }> => ({
  status: res.status,
  body: (await res.json()) as T
});

const acceptWs = (res: Response) => {
  expect(res.status).toBe(101);
  const ws = res.webSocket!;
  ws.accept();
  let closed: { code: number; reason: string } | undefined;
  ws.addEventListener("close", (evt) => {
    closed = { code: evt.code, reason: evt.reason };
  });
  return { ws, getClosed: () => closed };
};

describe("Milestone 4: Org Cloud, Billing & Caps", () => {
  it("enforces admin control, Stripe org routing, member spend caps across deleted sessions, and personal isolation", async () => {
    const orgId = newId("org_m4c");
    const admin = newId("user_admin");
    const alice = newId("user_alice");
    const bob = newId("user_bob");
    await seedDirectoryOrg(orgId, [
      { userId: admin, role: "admin" },
      { userId: alice, role: "member" },
      { userId: bob, role: "member" }
    ]);

    const adminTok = `${admin}@${orgId}`;
    const aliceTok = `${alice}@${orgId}`;
    const bobTok = `${bob}@${orgId}`;

    // Before enable: status reflects orgCloudEnabled=false and session creation fails 403 org_cloud_disabled.
    expect(await jsonOf(await api("GET", `/cloud/org/${orgId}`, aliceTok))).toMatchObject({
      status: 200,
      body: {
        state: "off",
        scope: "org",
        orgCloudEnabled: false,
        isAdmin: false,
        memberMonthlyCredits: 0,
        memberMonthlyCap: null
      }
    });
    expect(await jsonOf(await api("POST", `/cloud/org/${orgId}/sessions`, aliceTok, { chatId: newId("chat"), spaceId: "sp1", repo: REPO }))).toMatchObject({
      status: 403,
      body: { error: "org_cloud_disabled" }
    });

    // Non-admins cannot mutate org Cloud config or billing.
    for (const [method, path, body] of [
      ["POST", `/cloud/org/${orgId}/enable`, {}],
      ["PUT", `/cloud/org/${orgId}/machine`, { machine: "large" }],
      ["PUT", `/cloud/org/${orgId}/reach`, { reach: "isolated" }],
      ["POST", `/cloud/org/${orgId}/billing/checkout`, { kind: "credits", packs: 1 }],
      ["POST", `/cloud/org/${orgId}/billing/portal`, {}],
      ["DELETE", `/cloud/org/${orgId}`, undefined],
      ["PUT", `/cloud/org/${orgId}/members/${alice}/cap`, { monthlyCreditCap: 100 }]
    ] as const) {
      expect((await api(method, path, aliceTok, body)).status, `${method} ${path}`).toBe(403);
    }

    // Admin enables Org Cloud -> creates org-cloud-* account device & enables orgCloudEnabled policy.
    const enabled = await jsonOf<{ state: string; deviceId: string; scope: string; orgCloudEnabled: boolean; isAdmin: boolean }>(
      await api("POST", `/cloud/org/${orgId}/enable`, adminTok, {})
    );
    expect(enabled.status).toBe(200);
    expect(enabled.body.state).toBe("ready");
    expect(enabled.body.deviceId.startsWith("org-cloud-")).toBe(true);
    expect(enabled.body.scope).toBe("org");
    expect(enabled.body.orgCloudEnabled).toBe(true);
    expect(enabled.body.isAdmin).toBe(true);

    // Policy synced in OrgRoom.
    const pol = await jsonOf<{ policies: { orgCloudEnabled: boolean } }>(await api("GET", `/org/${orgId}/policies`, aliceTok));
    expect(pol).toMatchObject({ status: 200, body: { policies: { orgCloudEnabled: true } } });

    // Admin configures machine & reach, preserving org Cloud decoration on status replies.
    const machRes = await jsonOf<{ machine: string; scope: string; orgCloudEnabled: boolean; isAdmin: boolean }>(
      await api("PUT", `/cloud/org/${orgId}/machine`, adminTok, { machine: "large" })
    );
    expect(machRes).toMatchObject({
      status: 200,
      body: { machine: "large", scope: "org", orgCloudEnabled: true, isAdmin: true }
    });
    const reachRes = await jsonOf<{ reach: string; scope: string; orgCloudEnabled: boolean; isAdmin: boolean }>(
      await api("PUT", `/cloud/org/${orgId}/reach`, adminTok, { reach: "devices" })
    );
    expect(reachRes).toMatchObject({
      status: 200,
      body: { reach: "devices", scope: "org", orgCloudEnabled: true, isAdmin: true }
    });

    // Org Stripe checkout + webhook routes exclusively to OrgCloudAccount, isolated from personal Cloud.
    const coRes = await jsonOf<{ url: string }>(
      await api("POST", `/cloud/org/${orgId}/billing/checkout`, adminTok, { kind: "credits", packs: 1 })
    );
    expect(coRes.status).toBe(200);
    expect(coRes.body.url).toContain("stripe.test");
    const stripeState = (await (await fetch("https://stripe.test/__calls")).json()) as {
      calls: { path: string; form: Record<string, string> }[];
    };
    const lastCheckout = stripeState.calls.at(-1)!;
    expect(lastCheckout.path).toBe("/v1/checkout/sessions");
    expect(lastCheckout.form["client_reference_id"]).toBe(`org:${orgId}`);
    expect(lastCheckout.form["metadata[scope]"]).toBe("org");
    expect(lastCheckout.form["metadata[userId]"]).toBe("__org__");

    const wh = await stripeWebhook({
      id: `evt_${crypto.randomUUID()}`,
      type: "checkout.session.completed",
      data: {
        object: {
          id: "cs_org_1",
          mode: "payment",
          payment_status: "paid",
          customer: "cus_org_m4",
          metadata: { orgId, userId: "__org__", scope: "org", credits: "5000" }
        }
      }
    });
    expect(wh.status).toBe(200);

    // Org billing shows 5000 extra credits (+ starting 1000) and org/admin scope metadata; personal billing for admin & alice remains 0.
    const orgBill = await jsonOf<{ credits: { extra: number; total: number }; scope: string; isAdmin: boolean }>(
      await api("GET", `/cloud/org/${orgId}/billing`, aliceTok)
    );
    expect(orgBill).toMatchObject({ status: 200, body: { scope: "org", isAdmin: false } });
    expect(orgBill.body.credits.extra).toBeGreaterThanOrEqual(6000);
    const adminBill = await jsonOf<{ scope: string; isAdmin: boolean }>(
      await api("GET", `/cloud/org/${orgId}/billing`, adminTok)
    );
    expect(adminBill).toMatchObject({ status: 200, body: { scope: "org", isAdmin: true } });

    const personalStatus = await jsonOf<{ state: string; credits: number }>(await api("GET", `/cloud/${orgId}`, aliceTok));
    expect(personalStatus).toMatchObject({ status: 200, body: { state: "off", credits: 0 } });

    // Admin credits API supports scope: "org".
    const adminGrant = await api(
      "POST",
      "/admin/cloud/credits",
      "Bearer test-admin-token",
      { orgId, scope: "org", credits: 250, reason: "m4 bonus" }
    );
    expect(adminGrant.status).toBe(200);

    // Member Alice creates an Org Cloud session and enrolls an org-cloud-* runner.
    const chatAlice = newId("chat");
    const created = await jsonOf<{ chatId: string; deviceId: string; createdByUserId: string; scope: string }>(
      await api("POST", `/cloud/org/${orgId}/sessions`, aliceTok, { chatId: chatAlice, spaceId: "sp1", repo: REPO })
    );
    expect(created.status).toBe(200);
    expect(created.body.deviceId.startsWith("org-cloud-")).toBe(true);
    expect(created.body.createdByUserId).toBe(alice);
    expect(created.body.scope).toBe("org");

    const code = await enrollCodeFor(created.body.deviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: alice }, created.body.deviceId, code, key.publicKey)).status).toBe(200);
    const tok = await runnerToken({ orgId, userId: alice }, created.body.deviceId, key);

    await expect
      .poll(
        async () =>
          ((await (await api("GET", `/cloud/org/${orgId}/sessions`, aliceTok)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === chatAlice)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    // Runner heartbeat & usage work on org-cloud-* token.
    expect((await api("POST", "/runner/heartbeat", `Bearer ${tok}`, { activeRuns: 0, clients: 1 })).status).toBe(200);

    // Bob cannot delete Alice's session; Alice (creator) can delete it.
    expect((await api("DELETE", `/cloud/org/${orgId}/sessions/${chatAlice}`, bobTok)).status).toBe(403);
    expect((await api("DELETE", `/cloud/org/${orgId}/sessions/${chatAlice}`, aliceTok)).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await (await api("GET", `/cloud/org/${orgId}/sessions`, aliceTok)).json()) as {
            sessions: { chatId: string }[];
          }).sessions.some((s) => s.chatId === chatAlice),
        { timeout: 15_000, interval: 50 }
      )
      .toBe(false);

    // Seed historical reconciled usage for Alice's deleted session + Bob's session to verify cap persistence.
    const today = dayKey(Date.now());
    const month = monthKey(Date.now());
    const orgCloudStub = env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId)));
    await runInDurableObject(orgCloudStub, (_instance, state) => {
      state.storage.sql.exec(
        "INSERT OR REPLACE INTO member_sandboxes (provider, sandbox_id, chat_id, created_by_user_id, created_at) VALUES ('boat', 'sb_alice_hist', ?, ?, ?)",
        chatAlice,
        alice,
        Date.now()
      );
      state.storage.sql.exec(
        "INSERT OR REPLACE INTO usage_days (day, provider, sandbox_id, sandbox_type, seconds, dollars, running, reconciled_at, closed, reconcile_error) VALUES (?, 'boat', 'sb_alice_hist', 'default', 3600, 1.5, 0, ?, 1, NULL)",
        today,
        Date.now()
      );
      state.storage.sql.exec(
        "INSERT OR IGNORE INTO member_sessions (chat_id, created_by_user_id, created_at) VALUES ('chat_bob_hist', ?, ?)",
        bob,
        Date.now()
      );
      state.storage.sql.exec(
        "INSERT OR REPLACE INTO member_sandboxes (provider, sandbox_id, chat_id, created_by_user_id, created_at) VALUES ('boat', 'sb_bob_hist', 'chat_bob_hist', ?, ?)",
        bob,
        Date.now()
      );
      state.storage.sql.exec(
        "INSERT OR REPLACE INTO usage_days (day, provider, sandbox_id, sandbox_type, seconds, dollars, running, reconciled_at, closed, reconcile_error) VALUES (?, 'boat', 'sb_bob_hist', 'default', 1800, 0.75, 0, ?, 1, NULL)",
        today,
        Date.now()
      );
    });

    // Org cap 50, Bob override 100 -> Alice (60 credits) exceeds cap even after her session was deleted!
    expect((await api("PATCH", `/org/${orgId}/policies`, adminTok, { orgCloudMemberMonthlyCreditCap: 50 })).status).toBe(200);
    const capSet = await jsonOf<{
      month: string;
      orgCap: number | null;
      totalCredits: number;
      members: Array<{ userId: string; credits: number; cap: number | null; remainingCap: number | null; capExceeded: boolean; sessions: number }>;
    }>(await api("PUT", `/cloud/org/${orgId}/members/${bob}/cap`, adminTok, { monthlyCreditCap: 100 }));
    expect(capSet.status).toBe(200);
    expect(capSet.body.month).toBe(month);
    expect(capSet.body.orgCap).toBe(50);

    const aliceUsage = capSet.body.members.find((m) => m.userId === alice)!;
    expect(aliceUsage.credits).toBe(60);
    expect(aliceUsage.cap).toBe(50);
    expect(aliceUsage.capExceeded).toBe(true);
    expect(aliceUsage.remainingCap).toBe(0);
    expect(aliceUsage.sessions).toBeGreaterThanOrEqual(1);

    const bobUsage = capSet.body.members.find((m) => m.userId === bob)!;
    expect(bobUsage.credits).toBe(30);
    expect(bobUsage.cap).toBe(100);
    expect(bobUsage.capExceeded).toBe(false);
    expect(bobUsage.remainingCap).toBe(70);

    // Alice blocked with 402 member_spend_cap_exceeded on session creation.
    expect(
      await jsonOf(
        await api("POST", `/cloud/org/${orgId}/sessions`, aliceTok, {
          chatId: newId("chat"),
          spaceId: "sp1",
          repo: REPO
        })
      )
    ).toMatchObject({ status: 402, body: { error: "member_spend_cap_exceeded" } });

    // Bob's private session is invisible to Alice, even with a known chat ID.
    const chatBob = newId("chat");
    const bobSess = await jsonOf<{ deviceId: string }>(
      await api("POST", `/cloud/org/${orgId}/sessions`, bobTok, { chatId: chatBob, spaceId: "sp1", repo: REPO })
    );
    expect(bobSess.status).toBe(200);
    // Before enrollment a teammate cannot become the first ChatRoom owner.
    expect((await api("GET", `/chat2/${chatBob}/stats`, aliceTok)).status).toBe(403);
    expect((await api("GET", `/chat2/${chatBob}/stats`, bobTok)).status).toBe(200);
    const bobCode = await enrollCodeFor(bobSess.body.deviceId);
    const bobKey = await runnerKey();
    expect((await enroll({ orgId, userId: bob }, bobSess.body.deviceId, bobCode, bobKey.publicKey)).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await (await api("GET", `/cloud/org/${orgId}/sessions`, bobTok)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === chatBob)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");
    expect((await api("POST", `/cloud/org/${orgId}/sessions/${chatBob}/sleep`, bobTok)).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await (await api("GET", `/cloud/org/${orgId}/sessions`, bobTok)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === chatBob)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("sleeping");
    const sessions = `/cloud/org/${orgId}/sessions`;
    const share = `/org/${orgId}/shares/${chatBob}`;
    const wake = () => api("POST", `${sessions}/${chatBob}/wake`, aliceTok, {});
    for (const token of [aliceTok, adminTok]) {
      expect((await jsonOf(await api("GET", sessions, token))).body).toMatchObject({ sessions: [] });
      expect((await api("POST", sessions, token, { chatId: chatBob, spaceId: "sp1", repo: REPO })).status).toBe(403);
      expect((await api("PUT", share, token, { hostKind: "org_cloud" })).status).toBe(403);
    }
    expect((await wake()).status).toBe(403);
    expect((await api("PUT", share, bobTok, {
      hostKind: "org_cloud", hostDeviceId: bobSess.body.deviceId, members: [{ userId: alice }]
    })).status).toBe(200);
    expect((await wake()).status).toBe(403);
    expect((await api("POST", `${share}/members`, bobTok, { userId: alice, role: "driver" })).status).toBe(200);
    expect((await api("POST", `${sessions}/${chatBob}/reach`, bobTok, { reach: "devices" })).status).toBe(409);
    // Alice is capped but Bob has credits. Only his cap applies to his thread.
    expect((await wake()).status).toBe(200);

    // Clearing Bob's cap reverts to orgCap (50).
    const cleared = await jsonOf<{ members: Array<{ userId: string; cap: number | null }> }>(
      await api("PUT", `/cloud/org/${orgId}/members/${bob}/cap`, adminTok, { monthlyCreditCap: null })
    );
    expect(cleared.status).toBe(200);
    expect(cleared.body.members.find((m) => m.userId === bob)?.cap).toBe(50);

    // Clean up Bob's session so test finishes without lingering sandboxes.
    expect((await api("DELETE", `/cloud/org/${orgId}/sessions/${chatBob}`, bobTok)).status).toBe(200);
  });
});

describe("Milestone 4: Org Vault & Policy Enforcement", () => {
  it("separates admin writes, member reads, local lease policy, org-cloud vs personal runners, and laptop ownership", async () => {
    const orgId = newId("org_m4v");
    const admin = newId("user_admin");
    const alice = newId("user_alice");
    const bob = newId("user_bob");
    await seedDirectoryOrg(orgId, [
      { userId: admin, role: "admin" },
      { userId: alice, role: "member" },
      { userId: bob, role: "member" }
    ]);

    const adminTok = `${admin}@${orgId}`;
    const aliceTok = `${alice}@${orgId}`;
    const bobTok = `${bob}@${orgId}`;

    // Non-admin rejected on all admin vault mutations.
    for (const [method, path, body] of [
      ["PUT", `/vault/org/${orgId}/credentials/codex`, { material: { token: "x" }, authorizedDevices: ["mac-1"] }],
      ["PATCH", `/vault/org/${orgId}/credentials/codex`, { authorizedDevices: ["mac-1"] }],
      ["DELETE", `/vault/org/${orgId}/credentials/codex`, undefined],
      ["POST", `/vault/org/${orgId}/accounts/codex/active`, { slot: "a1" }],
      ["PATCH", `/vault/org/${orgId}/accounts/codex/a1`, { displayName: "Org" }],
      ["DELETE", `/vault/org/${orgId}/accounts/codex/a1`, undefined],
      ["POST", `/vault/org/${orgId}/devices/mac-1/revoke`, undefined],
      ["POST", `/vault/org/${orgId}/disable`, { disabled: false }],
      ["POST", `/vault/org/${orgId}/github/device`, { authorizedDevices: ["mac-1"] }],
      ["PUT", `/vault/org/${orgId}/connections/mcp:org`, { name: "Org", url: "https://example.com/mcp", authKind: "none" }],
      ["PATCH", `/vault/org/${orgId}/connections/mcp:org`, { enabled: true }],
      ["DELETE", `/vault/org/${orgId}/connections/mcp:org`, undefined],
      ["POST", `/vault/org/${orgId}/connections/mcp:org/disconnect`, undefined]
    ] as const) {
      expect((await api(method, path, aliceTok, body)).status, `${method} ${path}`).toBe(403);
    }

    // Admin sets up credentials, GitHub, and MCP connection; Vault status replies preserve scope, allowLocalVaultLeases, and isAdmin.
    const putVaultRes = await jsonOf<{ scope: string; allowLocalVaultLeases: boolean; isAdmin: boolean }>(
      await api("PUT", `/vault/org/${orgId}/credentials/openai-key`, adminTok, { material: { key: "sk-org-key-0123456789" }, authorizedDevices: ["mac-alice"] })
    );
    expect(putVaultRes).toMatchObject({ status: 200, body: { scope: "org", allowLocalVaultLeases: false, isAdmin: true } });
    expect(
      (await api("PUT", `/vault/org/${orgId}/connections/mcp:org`, adminTok, { name: "Org", url: "https://example.com/mcp", authKind: "none" })).status
    ).toBe(200);
    expect((await api("POST", `/vault/org/${orgId}/github/device`, adminTok, { authorizedDevices: ["org-cloud-1"] })).status).toBe(200);

    // Members can read status, accounts, github repos/branches, and connections.
    expect(await jsonOf(await api("GET", `/vault/org/${orgId}`, aliceTok))).toMatchObject({
      status: 200,
      body: { scope: "org", allowLocalVaultLeases: false, isAdmin: false }
    });
    expect((await api("GET", `/vault/org/${orgId}/accounts/codex`, aliceTok)).status).toBe(200);
    expect((await api("GET", `/vault/org/${orgId}/github/repos`, aliceTok)).status).toBe(200);
    expect((await api("GET", `/vault/org/${orgId}/github/branches?repo=acme/app`, aliceTok)).status).toBe(200);
    expect((await api("GET", `/vault/org/${orgId}/connections`, aliceTok)).status).toBe(200);

    // With allowLocalVaultLeases=false, local laptop enroll and grants fail with 403 local_vault_leases_disabled.
    expect(
      await jsonOf(
        await api("POST", `/vault/org/${orgId}/devices/enroll`, aliceTok, {
          deviceId: "mac-alice",
          kind: "laptop",
          publicKey: "a".repeat(43)
        })
      )
    ).toMatchObject({ status: 403, body: { error: "local_vault_leases_disabled" } });

    const grantBody = { provider: "codex", deviceId: "mac-alice", ts: 1_800_000_000_000, sig: "c2ln" };
    for (const [path, body] of [
      [`/vault/org/${orgId}/grant`, grantBody],
      [`/vault/org/${orgId}/grants`, { providers: ["codex"], deviceId: "mac-alice", ts: 1_800_000_000_000, sig: "c2ln" }],
      [`/vault/org/${orgId}/connections/grant`, { id: "mcp:org", deviceId: "mac-alice", ts: 1_800_000_000_000, sig: "c2ln" }],
      [`/vault/org/${orgId}/connections/grants`, { ids: ["mcp:org"], deviceId: "mac-alice", ts: 1_800_000_000_000, sig: "c2ln" }]
    ] as const) {
      expect(await jsonOf(await api("POST", path, aliceTok, body))).toMatchObject({
        status: 403,
        body: { error: "local_vault_leases_disabled" }
      });
    }

    // Seed OrgCloudAccount with an org-cloud-* session for GitHub repo verification.
    expect((await api("POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);
    const chatId = newId("chat");
    const sess = await jsonOf<{ deviceId: string }>(
      await api("POST", `/cloud/org/${orgId}/sessions`, aliceTok, { chatId, spaceId: "sp1", repo: REPO })
    );
    expect(sess.status).toBe(200);
    const code = await enrollCodeFor(sess.body.deviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: alice }, sess.body.deviceId, code, key.publicKey)).status).toBe(200);
    const orgRunnerJwt = await runnerToken({ orgId, userId: alice }, sess.body.deviceId, key);

    // org-cloud-* runner ALWAYS gets grants even with allowLocalVaultLeases=false, and GitHub checks repoOfDevice!
    expect(
      (
        await api("POST", `/vault/org/${orgId}/grant`, `Bearer ${orgRunnerJwt}`, {
          provider: "codex",
          deviceId: sess.body.deviceId,
          ts: 1_800_000_000_000,
          sig: "c2ln"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/vault/org/${orgId}/grant`, `Bearer ${orgRunnerJwt}`, {
          provider: "github",
          deviceId: sess.body.deviceId,
          ts: 1_800_000_000_001,
          sig: "c2ln",
          repo: "acme/app"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/vault/org/${orgId}/grant`, `Bearer ${orgRunnerJwt}`, {
          provider: "github",
          deviceId: sess.body.deviceId,
          ts: 1_800_000_000_002,
          sig: "c2ln",
          repo: "evil/other"
        })
      ).status
    ).toBe(403);
    expect((await api("GET", `/vault/org/${orgId}/connections`, `Bearer ${orgRunnerJwt}`)).status).toBe(200);
    expect(
      (
        await api("POST", `/vault/org/${orgId}/connections/grant`, `Bearer ${orgRunnerJwt}`, {
          id: "mcp:org",
          deviceId: sess.body.deviceId,
          ts: 1_800_000_000_003,
          sig: "c2ln"
        })
      ).status
    ).toBe(200);

    // Personal cloud-* runner rejected on /vault/org/:orgId/*.
    const personalRunnerJwt = `runner:${alice}@${orgId}:cloud-personal-1`;
    expect(
      (
        await api("POST", `/vault/org/${orgId}/grant`, `Bearer ${personalRunnerJwt}`, {
          provider: "codex",
          deviceId: "cloud-personal-1",
          ts: 1_800_000_000_000,
          sig: "c2ln"
        })
      ).status
    ).toBe(403);

    // Enable allowLocalVaultLeases=true: Alice can enroll laptop (cloud-*/org-cloud-* still rejected), Bob cannot spoof Alice's laptop!
    expect((await api("PATCH", `/org/${orgId}/policies`, adminTok, { allowLocalVaultLeases: true })).status).toBe(200);
    expect(
      (await api("POST", `/vault/org/${orgId}/devices/enroll`, aliceTok, { deviceId: "org-cloud-bad", kind: "laptop", publicKey: "a".repeat(43) })).status
    ).toBe(400);
    const enrollAliceRes = await jsonOf<{ scope: string; allowLocalVaultLeases: boolean; isAdmin: boolean }>(
      await api("POST", `/vault/org/${orgId}/devices/enroll`, aliceTok, { deviceId: "mac-alice", kind: "laptop", publicKey: "a".repeat(43) })
    );
    expect(enrollAliceRes).toMatchObject({ status: 200, body: { scope: "org", allowLocalVaultLeases: true, isAdmin: false } });

    expect((await api("POST", `/vault/org/${orgId}/grant`, aliceTok, grantBody)).status).toBe(200);
    expect((await api("POST", `/vault/org/${orgId}/grant`, bobTok, grantBody)).status).toBe(403);
    expect(
      (await api("POST", `/vault/org/${orgId}/connections/grant`, bobTok, { id: "mcp:org", deviceId: "mac-alice", ts: 1_800_000_000_000, sig: "c2ln" })).status
    ).toBe(403);

    expect((await api("DELETE", `/cloud/org/${orgId}/sessions/${chatId}`, aliceTok)).status).toBe(200);
  });
});

describe("Milestone 4: End-to-End Offboarding & OrgPurgeWorkflow", () => {
  it("evicts across Org/Chat/Device/Preview rooms, revokes org vault laptops, freezes local shares, and transfers org_cloud shares on DELETE /members/:id", async () => {
    const orgId = newId("org_m4o");
    const admin = newId("user_admin");
    const alice = newId("user_alice");
    const bob = newId("user_bob");

    // Seed WorkOS fake + UserDirectory so handleAuthRoute works.
    await workosControl("__orgs", { id: orgId, name: "Offboard Corp" });
    await workosControl("__users", { id: admin, email: `${admin}@example.net`, email_verified: true });
    await workosControl("__users", { id: alice, email: `${alice}@example.net`, email_verified: true });
    await workosControl("__users", { id: bob, email: `${bob}@example.net`, email_verified: true });
    await workosControl("__memberships", { user_id: admin, organization_id: orgId, role: "admin", email: `${admin}@example.net`, organization_name: "Offboard Corp" });
    const mAlice = await workosControl("__memberships", { user_id: alice, organization_id: orgId, role: "member", email: `${alice}@example.net`, organization_name: "Offboard Corp" });
    await workosControl("__memberships", { user_id: bob, organization_id: orgId, role: "member", email: `${bob}@example.net`, organization_name: "Offboard Corp" });
    await seedDirectoryOrg(orgId, [
      { userId: admin, role: "admin", orgName: "Offboard Corp" },
      { userId: alice, role: "member" },
      { userId: bob, role: "member" }
    ]);

    const adminTok = `${admin}@${orgId}`;
    const aliceTok = `${alice}@${orgId}`;
    const bobTok = `${bob}@${orgId}`;

    // Enable Org Cloud + Local Vault Leases & enroll Alice's laptop.
    expect((await api("POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);
    expect((await api("PATCH", `/org/${orgId}/policies`, adminTok, { allowLocalVaultLeases: true })).status).toBe(200);
    expect(
      (await api("POST", `/vault/org/${orgId}/devices/enroll`, aliceTok, { deviceId: "mac-alice-1", kind: "laptop", publicKey: "a".repeat(43) })).status
    ).toBe(200);

    // Alice owns a local share and an org_cloud share, plus an active Org Cloud session.
    const localChatId = newId("chat_loc");
    const orgCloudChatId = newId("chat_oc");
    const localDeviceId = newId("mac");

    const ocCreated = await jsonOf<{ deviceId: string }>(
      await api("POST", `/cloud/org/${orgId}/sessions`, aliceTok, { chatId: orgCloudChatId, spaceId: "sp1", repo: REPO })
    );
    expect(ocCreated.status).toBe(200);
    const orgCloudDeviceId = ocCreated.body.deviceId;

    expect((await api("PUT", `/org/${orgId}/shares/${localChatId}`, aliceTok, { orgRole: "viewer" })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${localChatId}`, aliceTok, {
          rootChatId: localChatId,
          spaceId: "sp1",
          hostKind: "local",
          hostDeviceId: localDeviceId,
          orgRole: "viewer"
        })
      ).status
    ).toBe(200);
    expect((await api("PUT", `/org/${orgId}/shares/${orgCloudChatId}`, aliceTok, { orgRole: "viewer" })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${orgCloudChatId}`, aliceTok, {
          rootChatId: orgCloudChatId,
          spaceId: "sp1",
          hostKind: "org_cloud",
          hostDeviceId: orgCloudDeviceId,
          orgRole: "driver"
        })
      ).status
    ).toBe(200);

    // Connect Alice & Bob across OrgRoom, ChatRoom, DeviceRoom (d3), and PreviewRoom (preview-chat1 + preview1).
    const aliceOrgWs = acceptWs(await api("GET", `/org/${orgId}/ws`, aliceTok, undefined, { upgrade: "websocket" }));
    const aliceChatWs = acceptWs(
      await api("GET", `/chat2/${orgCloudChatId}/ws?device=${localDeviceId}&chatId=${orgCloudChatId}`, aliceTok, undefined, { upgrade: "websocket" })
    );
    const bobChatWs = acceptWs(
      await api("GET", `/chat2/${orgCloudChatId}/ws?device=mac_bob&chatId=${orgCloudChatId}`, bobTok, undefined, { upgrade: "websocket" })
    );

    const aliceDeviceWs = acceptWs(
      await api("GET", `/org/${orgId}/device/${orgCloudDeviceId}/ws?role=client&connId=c1&chatId=${orgCloudChatId}`, aliceTok, undefined, {
        upgrade: "websocket"
      })
    );
    const bobDeviceWs = acceptWs(
      await api("GET", `/org/${orgId}/device/${orgCloudDeviceId}/ws?role=client&connId=c2&chatId=${orgCloudChatId}`, bobTok, undefined, {
        upgrade: "websocket"
      })
    );

    const previewChatStub = env.PREVIEW_ROOMS.get(env.PREVIEW_ROOMS.idFromName(`preview-chat1/${orgCloudChatId}`));
    const alicePreviewChatWs = acceptWs(
      await previewChatStub.fetch("https://preview/ws?device=mac-alice-1", {
        headers: { upgrade: "websocket", [USER_ID_HEADER]: alice, [PREVIEW_CHAT_ID_HEADER]: orgCloudChatId }
      })
    );
    const bobPreviewChatWs = acceptWs(
      await previewChatStub.fetch("https://preview/ws?device=mac-bob-1", {
        headers: { upgrade: "websocket", [USER_ID_HEADER]: bob, [PREVIEW_CHAT_ID_HEADER]: orgCloudChatId }
      })
    );
    const aliceUserPreviewStub = env.PREVIEW_ROOMS.get(env.PREVIEW_ROOMS.idFromName(`preview1/${orgId}/${alice}`));
    const aliceUserPreviewWs = acceptWs(
      await aliceUserPreviewStub.fetch("https://preview/ws?device=mac-alice-1", {
        headers: { upgrade: "websocket", [USER_ID_HEADER]: alice }
      })
    );

    // Admin removes Alice via DELETE /auth/orgs/:orgId/members/:membershipId.
    const { handleAuthRoute } = await import("../../src/auth-routes");
    const delUrl = new URL(`https://edge.test/auth/orgs/${orgId}/members/${mAlice.id}`);
    const delRes = (await handleAuthRoute(
      new Request(delUrl, { method: "DELETE", headers: { authorization: `Bearer ${adminTok}` } }),
      edgeEnv,
      delUrl
    ))!;
    expect(delRes.status).toBe(200);

    // Alice's WebSockets across ALL 4 room types close with 4403 "membership_revoked"; Bob stays open!
    await expect.poll(() => aliceOrgWs.getClosed()).toEqual({ code: 4403, reason: "membership_revoked" });
    await expect.poll(() => aliceChatWs.getClosed()).toEqual({ code: 4403, reason: "membership_revoked" });
    await expect.poll(() => aliceDeviceWs.getClosed()).toEqual({ code: 4403, reason: "membership_revoked" });
    await expect.poll(() => alicePreviewChatWs.getClosed()).toEqual({ code: 4403, reason: "membership_revoked" });
    await expect.poll(() => aliceUserPreviewWs.getClosed()).toEqual({ code: 4403, reason: "membership_revoked" });
    expect(bobChatWs.getClosed()).toBeUndefined();
    expect(bobDeviceWs.getClosed()).toBeUndefined();
    expect(bobPreviewChatWs.getClosed()).toBeUndefined();

    // Org Vault revoked Alice's laptop; grants using mac-alice-1 fail.
    const vaultCalls = await env.VAULT.calls();
    expect(vaultCalls.some((c) => c.method === "revokeUserDevices" && c.args[0] === orgId && c.args[1] === alice)).toBe(true);
    expect(await jsonOf(await api("GET", `/vault/org/${orgId}`, aliceTok))).toMatchObject({
      status: 403,
      body: { error: "membership_revoked" }
    });
    expect(await jsonOf(await api("GET", `/cloud/org/${orgId}`, aliceTok))).toMatchObject({
      status: 403,
      body: { error: "membership_revoked" }
    });

    // Share ACL state: local share is frozen=true; org_cloud share transferred ownerUserId -> admin with frozen=false!
    const sharesRes = await jsonOf<{
      shares: Array<{ chatId: string; ownerUserId: string; frozen: boolean; hostKind: string }>;
    }>(await api("GET", `/org/${orgId}/shares`, adminTok));
    expect(sharesRes.status).toBe(200);
    const localShare = sharesRes.body.shares.find((s) => s.chatId === localChatId)!;
    expect(localShare.frozen).toBe(true);
    expect(localShare.ownerUserId).toBe(alice);
    const orgCloudShare = sharesRes.body.shares.find((s) => s.chatId === orgCloudChatId)!;
    expect(orgCloudShare.frozen).toBe(false);
    expect(orgCloudShare.ownerUserId).toBe(admin);

    // OrgCloudAccount kept createdByUserId=alice for billing while transferring live ownerUserId/runner token minting to admin!
    const sessList = await jsonOf<{ sessions: Array<{ chatId: string; createdByUserId: string }> }>(
      await api("GET", `/cloud/org/${orgId}/sessions`, adminTok)
    );
    expect(sessList.body.sessions.find((s) => s.chatId === orgCloudChatId)?.createdByUserId).toBe(alice);

    const code = await enrollCodeFor(orgCloudDeviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: alice }, orgCloudDeviceId, code, key.publicKey)).status).toBe(200);
    const nextRunnerTok = await runnerToken({ orgId, userId: alice }, orgCloudDeviceId, key);
    const tokClaims = JSON.parse(atob(nextRunnerTok.split(".")[1]!.replace(/-/g, "+").replace(/_/g, "/"))) as { sub: string };
    expect(tokClaims.sub).toBe(admin);

    // Clean up cloud session.
    expect((await api("DELETE", `/cloud/org/${orgId}/sessions/${orgCloudChatId}`, adminTok)).status).toBe(200);
  });

  it("evicts on POST /leave and DELETE /auth/me, and OrgPurgeWorkflow destroys OrgCloudAccount & Org Vault", async () => {
    const orgId = newId("org_m4p");
    const admin = newId("user_admin");
    const leaver = newId("user_leaver");
    const selfDeleter = newId("user_selfdel");

    await workosControl("__orgs", { id: orgId, name: "Purge Corp" });
    await workosControl("__users", { id: admin, email: `${admin}@example.net`, email_verified: true });
    await workosControl("__users", { id: leaver, email: `${leaver}@example.net`, email_verified: true });
    await workosControl("__users", { id: selfDeleter, email: `${selfDeleter}@example.net`, email_verified: true });
    await workosControl("__memberships", { user_id: admin, organization_id: orgId, role: "admin", email: `${admin}@example.net`, organization_name: "Purge Corp" });
    await workosControl("__memberships", { user_id: leaver, organization_id: orgId, role: "member", email: `${leaver}@example.net`, organization_name: "Purge Corp" });
    await workosControl("__memberships", { user_id: selfDeleter, organization_id: orgId, role: "member", email: `${selfDeleter}@example.net`, organization_name: "Purge Corp" });
    await seedDirectoryOrg(orgId, [
      { userId: admin, role: "admin", orgName: "Purge Corp" },
      { userId: leaver, role: "member" },
      { userId: selfDeleter, role: "member" }
    ]);

    const adminTok = `${admin}@${orgId}`;
    const leaverTok = `${leaver}@${orgId}`;
    const selfTok = `${selfDeleter}@${orgId}`;

    expect((await api("POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);

    // Share owned by selfDeleter (org_cloud) + leaver connects to OrgRoom WS.
    const selfOcChat = newId("chat_sd");
    const sdSess = await jsonOf<{ deviceId: string }>(
      await api("POST", `/cloud/org/${orgId}/sessions`, selfTok, { chatId: selfOcChat, spaceId: "sp1", repo: REPO })
    );
    expect(sdSess.status).toBe(200);
    const sdCode = await enrollCodeFor(sdSess.body.deviceId);
    const sdKey = await runnerKey();
    expect((await enroll({ orgId, userId: selfDeleter }, sdSess.body.deviceId, sdCode, sdKey.publicKey)).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await (await api("GET", `/cloud/org/${orgId}/sessions`, selfTok)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === selfOcChat)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");
    expect((await api("PUT", `/org/${orgId}/shares/${selfOcChat}`, selfTok, { orgRole: "viewer" })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${selfOcChat}`, selfTok, {
          rootChatId: selfOcChat,
          spaceId: "sp1",
          hostKind: "org_cloud",
          hostDeviceId: sdSess.body.deviceId,
          orgRole: "driver"
        })
      ).status
    ).toBe(200);

    const leaverWs = acceptWs(await api("GET", `/org/${orgId}/ws`, leaverTok, undefined, { upgrade: "websocket" }));
    const selfWs = acceptWs(await api("GET", `/org/${orgId}/ws`, selfTok, undefined, { upgrade: "websocket" }));

    const { handleAuthRoute } = await import("../../src/auth-routes");
    // 1. Leaver calls POST /auth/orgs/:orgId/leave.
    const leaveUrl = new URL(`https://edge.test/auth/orgs/${orgId}/leave`);
    const leaveRes = (await handleAuthRoute(
      new Request(leaveUrl, { method: "POST", headers: { authorization: `Bearer ${leaverTok}` } }),
      edgeEnv,
      leaveUrl
    ))!;
    expect(leaveRes.status).toBe(200);
    await expect.poll(() => leaverWs.getClosed()).toEqual({ code: 4403, reason: "membership_revoked" });

    // 2. selfDeleter calls DELETE /auth/me with confirm + step-up.
    const exchUrl = new URL("https://edge.test/auth/exchange");
    const exchRes = (await handleAuthRoute(
      new Request(exchUrl, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ code: `code:${selfDeleter}` })
      }),
      edgeEnv,
      exchUrl
    ))!;
    const { stepUp } = (await exchRes.json()) as { stepUp: { token: string } };
    const delMeUrl = new URL("https://edge.test/auth/me");
    const delMeRes = (await handleAuthRoute(
      new Request(delMeUrl, {
        method: "DELETE",
        headers: { authorization: `Bearer ${selfTok}`, "content-type": "application/json" },
        body: JSON.stringify({ confirm: `${selfDeleter}@example.net`, stepUp: stepUp.token })
      }),
      edgeEnv,
      delMeUrl
    ))!;
    expect(delMeRes.status).toBe(200);
    await expect.poll(() => selfWs.getClosed()).toEqual({ code: 4403, reason: "membership_revoked" });

    // selfDeleter's org_cloud share transferred to admin!
    const sharesAfterSelf = await jsonOf<{ shares: Array<{ chatId: string; ownerUserId: string; frozen: boolean }> }>(
      await api("GET", `/org/${orgId}/shares`, adminTok)
    );
    expect(sharesAfterSelf.body.shares.find((s) => s.chatId === selfOcChat)).toMatchObject({
      ownerUserId: admin,
      frozen: false
    });

    // 3. Admin deletes the entire org -> OrgPurgeWorkflow tears down OrgCloudAccount & Org Vault!
    const adminExch = (await handleAuthRoute(
      new Request(exchUrl, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ code: `code:${admin}` })
      }),
      edgeEnv,
      exchUrl
    ))!;
    const { stepUp: adminStep } = (await adminExch.json()) as { stepUp: { token: string } };

    // First delete active cloud session cleanly or let OrgPurgeWorkflow tear down OrgCloudAccount!
    await using orgPurges = await introspectWorkflow(env.ORG_PURGE);
    const delOrgUrl = new URL(`https://edge.test/auth/orgs/${orgId}`);
    const delOrgRes = (await handleAuthRoute(
      new Request(delOrgUrl, {
        method: "DELETE",
        headers: { authorization: `Bearer ${adminTok}`, "content-type": "application/json" },
        body: JSON.stringify({ confirm: "Purge Corp", stepUp: adminStep.token })
      }),
      edgeEnv,
      delOrgUrl
    ))!;
    expect(delOrgRes.status).toBe(200);

    const [wf] = await orgPurges.get();
    await wf!.waitForStatus("complete");

    const calls = await env.VAULT.calls();
    expect(calls.some((c) => c.method === "purgeOrg" && c.args[0] === orgId)).toBe(true);

    // OrgCloudAccount is off with zero sessions; OrgRoom is gone.
    const ocStub = env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId)));
    const st = await ocStub.status({ orgId, userId: "__org__" });
    expect(st.ok && st.value.state).toBe("off");
    const sessAfter = await ocStub.listSessions({ orgId, userId: "__org__" });
    expect(sessAfter.ok && sessAfter.value.sessions).toEqual([]);
    const roomPol = await env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId))).getPolicies();
    expect(roomPol).toBeNull();
    const sandboxes = (await boatState()).sandboxes.filter((s) => s.env.ZERON_RUNNER_ENROLL?.includes(sdSess.body.deviceId));
    expect(sandboxes.every((s) => s.deleted)).toBe(true);
  });
});
