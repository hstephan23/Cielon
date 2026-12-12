import { env, runInDurableObject, SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import type { Env } from "../../src/env";
import { AUTH_USER_HEADER } from "../../src/env";
import {
  addCredits,
  dayKey,
  dayStart,
  ensureMeteringTables,
  monthKey,
  recordSandbox,
  upsertUsage
} from "../../src/cloud/metering";
import { orgCloudAccountName } from "../../src/cloud/policy";
import type { OrgCloudAccount } from "../../src/cloud/org-cloud-account";
import type { SessionRecord } from "../../src/cloud/cloud-account";
import { call, enroll, enrollCodeFor, REPO, runnerKey } from "./cloud-helpers";

const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;
const DAY = 86_400_000;

const orgStub = (orgId: string) =>
  env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId)));

const seedMember = async (orgId: string, userId: string, role: "admin" | "member") => {
  const dir = env.USER_DIRECTORY!.get(env.USER_DIRECTORY!.idFromName("users1"));
  const now = new Date().toISOString();
  await dir.upsertOrganization({
    id: orgId,
    name: `Org ${orgId}`,
    external_id: null,
    domains: [],
    created_at: now,
    updated_at: now
  });
  await dir.upsertMembership({
    id: `om_${userId}_${orgId}`,
    organization_id: orgId,
    user_id: userId,
    role,
    status: "active",
    created_at: now,
    updated_at: now
  });
};

describe("Org Cloud transfer resumability, needsAdmin freeze, and usage attribution", () => {
  it("persists pendingTransfer and resumes interrupted chat2 transfer on subsequent reassignUserSessions and reconcile", async () => {
    const orgId = newId("org_tr");
    const alice = newId("user_alice");
    const bob = newId("user_bob");
    const adminTok = `Bearer ${alice}@${orgId}`;
    const chatId = newId("chat_tr");
    await seedMember(orgId, alice, "admin");
    await seedMember(orgId, bob, "admin");

    await runInDurableObject(orgStub(orgId), (instance) => {
      const sql = (instance as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      addCredits(sql, {
        at: Date.now(),
        credits: 500,
        reason: "seed"
      });
    });
    expect((await call("POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);

    const createRes = await call("POST", `/cloud/org/${orgId}/sessions`, adminTok, {
      chatId,
      spaceId: "sp1",
      repo: REPO
    });
    expect(createRes.status).toBe(200);
    const { deviceId } = (await createRes.json()) as { deviceId: string };
    const code = await enrollCodeFor(deviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: alice }, deviceId, code, key.publicKey)).status).toBe(200);

    await expect
      .poll(
        async () =>
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, adminTok)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === chatId)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    // Seed ChatRoom owner as alice so /transfer-owner effect is observable.
    const chatRoom = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    expect(
      (await chatRoom.fetch("https://chat/stats", { headers: { [AUTH_USER_HEADER]: alice } })).status
    ).toBe(200);

    // Simulate transient chat2 failure using a temporary Proxy over origEnv during first reassign.
    const firstResult = await runInDurableObject(orgStub(orgId), async (instance) => {
      const acct = instance as unknown as OrgCloudAccount & {
        env: Env;
        sessions: Map<string, SessionRecord>;
      };
      const origEnv = acct.env;
      const origChatNs = origEnv.CHAT_ROOMS;
      const failingChatNs = new Proxy(origChatNs, {
        get(target, prop, receiver) {
          if (prop === "get") {
            return () => ({
              fetch: async () => new Response("transient error", { status: 503 })
            });
          }
          const value = Reflect.get(target, prop, receiver);
          return typeof value === "function" ? value.bind(target) : value;
        }
      });
      acct.env = new Proxy(origEnv, {
        get(target, prop, receiver) {
          if (prop === "CHAT_ROOMS") return failingChatNs;
          return Reflect.get(target, prop, receiver);
        }
      });
      try {
        const out = await acct.reassignUserSessions(alice, bob);
        const s = acct.sessions.get(chatId)!;
        return {
          out,
          ownerUserId: s.ownerUserId,
          createdByUserId: s.createdByUserId,
          pendingTransfer: s.pendingTransfer
        };
      } finally {
        acct.env = origEnv;
      }
    });

    expect(firstResult.out.reassigned).toBe(1);
    expect(firstResult.out.pending).toBe(1);
    expect(firstResult.ownerUserId).toBe(bob);
    expect(firstResult.createdByUserId).toBe(alice);
    expect(firstResult.pendingTransfer).toMatchObject({
      fromUserId: alice,
      toUserId: bob,
      deviceTransferred: true,
      chatTransferred: false,
      reachPushed: true
    });

    // ChatRoom is still owned by alice while pendingTransfer awaits retry.
    const ownerBeforeRetry = (await (
      await chatRoom.fetch("https://chat/acl-owner", { headers: { [AUTH_USER_HEADER]: bob } })
    ).json()) as { owner: string | null };
    expect(ownerBeforeRetry.owner).toBe(alice);

    // Subsequent reassignUserSessions(alice, bob) MUST NOT skip even though ownerUserId is already bob.
    const retryResult = await orgStub(orgId).reassignUserSessions(alice, bob);
    expect(retryResult.reassigned).toBe(1);
    expect(retryResult.pending).toBe(0);

    const ownerAfterRetry = (await (
      await chatRoom.fetch("https://chat/acl-owner", { headers: { [AUTH_USER_HEADER]: bob } })
    ).json()) as { owner: string | null };
    expect(ownerAfterRetry.owner).toBe(bob);

    const clearedPending = await runInDurableObject(orgStub(orgId), (instance) => {
      const acct = instance as unknown as { sessions: Map<string, SessionRecord> };
      return acct.sessions.get(chatId)?.pendingTransfer;
    });
    expect(clearedPending).toBeUndefined();

    // Also verify reconcile() / alarm() retries a pendingTransfer when triggered independently.
    await runInDurableObject(orgStub(orgId), async (instance) => {
      const acct = instance as unknown as OrgCloudAccount & {
        sessions: Map<string, SessionRecord>;
        saveSession(s: SessionRecord): Promise<void>;
      };
      const s = acct.sessions.get(chatId)!;
      s.pendingTransfer = {
        fromUserId: alice,
        toUserId: bob,
        deviceTransferred: true,
        chatTransferred: false,
        reachPushed: true
      };
      await acct.saveSession(s);
    });
    await chatRoom.fetch("https://chat/transfer-owner", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: bob, "content-type": "application/json" },
      body: JSON.stringify({ newOwnerUserId: alice, oldOwnerUserId: bob })
    });
    await orgStub(orgId).reconcile(Date.now(), false);
    const ownerAfterReconcile = (await (
      await chatRoom.fetch("https://chat/acl-owner", { headers: { [AUTH_USER_HEADER]: bob } })
    ).json()) as { owner: string | null };
    expect(ownerAfterReconcile.owner).toBe(bob);
  });

  it("handles no-admin-available with needsAdmin freeze, blocks wake/autoWake, and resumes once assigned to an admin", async () => {
    const orgId = newId("org_noadm");
    const alice = newId("user_alice");
    const member = newId("user_member");
    const newAdmin = newId("user_newadmin");
    const chatId = newId("chat_noadm");
    await seedMember(orgId, alice, "admin");
    await seedMember(orgId, member, "member");

    await runInDurableObject(orgStub(orgId), (instance) => {
      const sql = (instance as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      addCredits(sql, {
        at: Date.now(),
        credits: 500,
        reason: "seed"
      });
    });
    expect((await call("POST", `/cloud/org/${orgId}/enable`, `Bearer ${alice}@${orgId}`, {})).status).toBe(200);
    const createRes = await call("POST", `/cloud/org/${orgId}/sessions`, `Bearer ${alice}@${orgId}`, {
      chatId,
      spaceId: "sp1",
      repo: REPO
    });
    expect(createRes.status).toBe(200);
    const { deviceId } = (await createRes.json()) as { deviceId: string };
    const code = await enrollCodeFor(deviceId);
    const key = await runnerKey();
    expect((await enroll({ orgId, userId: alice }, deviceId, code, key.publicKey)).status).toBe(200);

    await expect
      .poll(
        async () =>
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, `Bearer ${alice}@${orgId}`)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === chatId)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    // Reassign with no replacement admin (null) -> frozen / needsAdmin and put to sleep.
    const freezeRes = await orgStub(orgId).reassignUserSessions(alice, null);
    expect(freezeRes.frozen).toBe(1);
    expect(freezeRes.reassigned).toBe(0);

    await expect
      .poll(
        async () =>
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, `Bearer ${member}@${orgId}`)).json()) as {
            sessions: { chatId: string; state: string; needsAdminTransfer?: boolean }[];
          }).sessions.find((s) => s.chatId === chatId),
        { timeout: 15_000, interval: 50 }
      )
      .toMatchObject({ state: "sleeping", needsAdminTransfer: true });

    // Wake, retry, and autoWake MUST fail gracefully while needsAdmin is set.
    const wakeBlocked = await orgStub(orgId).orgWakeSession({ orgId, userId: newAdmin }, chatId, {});
    expect(wakeBlocked).toMatchObject({ ok: false, status: 409, error: "needs_admin" });
    const retryBlocked = await orgStub(orgId).retrySession({ orgId, userId: newAdmin }, chatId, "https://edge.test");
    expect(retryBlocked).toMatchObject({ ok: false, status: 409, error: "needs_admin" });
    expect(await orgStub(orgId).autoWake({ orgId, userId: newAdmin }, deviceId, "https://edge.test")).toBe(false);

    // Assign to newly promoted admin -> clears needsAdmin and wake succeeds!
    const assigned = await orgStub(orgId).reassignUserSessions(alice, newAdmin);
    expect(assigned.reassigned).toBe(1);
    expect(assigned.frozen).toBe(0);

    const wakeOk = await orgStub(orgId).orgWakeSession({ orgId, userId: newAdmin }, chatId, {});
    expect(wakeOk.ok).toBe(true);
  });

  it("preserves createdByUserId history while attributing ongoing usage to active ownerUserId and enforcing spend limits consistently", async () => {
    const orgId = newId("org_usage");
    const alice = newId("user_alice");
    const bob = newId("user_bob");
    const chatId = newId("chat_usage");
    const now = Date.now();
    const today = dayKey(now);
    const yesterday = dayKey(dayStart(today) - DAY);
    const month = monthKey(now);
    await seedMember(orgId, alice, "admin");
    await seedMember(orgId, bob, "admin");

    expect((await call("POST", `/cloud/org/${orgId}/enable`, `Bearer ${alice}@${orgId}`, {})).status).toBe(200);

    const sandboxId = "bx_reassigned_1";
    const deviceId = "org-cloud-dev-usage1";

    // Seed session created by alice with historical usage BEFORE reassignment (yesterday 120s, today 120s).
    await runInDurableObject(orgStub(orgId), async (instance) => {
      const acct = instance as unknown as OrgCloudAccount & {
        sessions: Map<string, SessionRecord>;
        byDevice: Map<string, string>;
        saveSession(s: SessionRecord): Promise<void>;
        sql(): SqlStorage;
      };
      const sql = acct.sql();
      addCredits(sql, { at: now - DAY, credits: 1000, reason: "seed" });
      ensureMeteringTables(sql);
      recordSandbox(sql, { provider: "boat", sandboxId, type: "default", createdAt: now - DAY, chatId });
      const s: SessionRecord = {
        chatId,
        spaceId: "sp1",
        repo: {
          fullName: "acme/app",
          cloneUrl: "https://github.com/acme/app.git",
          defaultBranch: "main",
          path: "/home/user/app"
        },
        deviceId,
        createdByUserId: alice,
        ownerUserId: alice,
        createdAt: now - DAY,
        state: "sleeping",
        generation: 1,
        provider: "boat",
        sandboxId,
        runnerKey: "key1",
        activeRuns: 0,
        clients: 0
      };
      acct.sessions.set(chatId, s);
      acct.byDevice.set(deviceId, chatId);
      sql.exec(
        "INSERT OR IGNORE INTO member_sessions (chat_id, created_by_user_id, created_at) VALUES (?, ?, ?)",
        chatId,
        alice,
        s.createdAt
      );
      sql.exec(
        "INSERT OR IGNORE INTO member_sandboxes (provider, sandbox_id, chat_id, created_by_user_id, created_at) VALUES (?, ?, ?, ?, ?)",
        "boat",
        sandboxId,
        chatId,
        alice,
        now - DAY
      );
      await acct.saveSession(s);

      upsertUsage(sql, {
        day: yesterday,
        provider: "boat",
        sandboxId,
        sandboxType: "default",
        seconds: 120,
        dollars: 0.2,
        running: false,
        reconciledAt: now - 1000,
        closed: true
      });
      upsertUsage(sql, {
        day: today,
        provider: "boat",
        sandboxId,
        sandboxType: "default",
        seconds: 120,
        dollars: 0.2,
        running: true,
        reconciledAt: now - 1000,
        closed: false
      });
    });

    // Reassign session from alice -> bob.
    await orgStub(orgId).reassignUserSessions(alice, bob);

    // Ongoing usage after reassignment on today (+180s = 300s total) + live awake credits (120s).
    await runInDurableObject(orgStub(orgId), async (instance) => {
      const acct = instance as unknown as OrgCloudAccount & {
        sessions: Map<string, SessionRecord>;
        saveSession(s: SessionRecord): Promise<void>;
        sql(): SqlStorage;
      };
      upsertUsage(acct.sql(), {
        day: today,
        provider: "boat",
        sandboxId,
        sandboxType: "default",
        seconds: 300,
        dollars: 0.5,
        running: true,
        reconciledAt: now,
        closed: false
      });
      const s = acct.sessions.get(chatId)!;
      s.state = "ready";
      s.awakeSince = now - 120_000;
      await acct.saveSession(s);
    });

    // Check createdByUserId preserved as alice while usage splits cleanly:
    const sessionsRes = await orgStub(orgId).listSessions({ orgId, userId: bob });
    expect(sessionsRes.ok).toBe(true);
    if (sessionsRes.ok) {
      expect(sessionsRes.value.sessions.find((x) => x.chatId === chatId)?.createdByUserId).toBe(alice);
    }

    const usageRes = await orgStub(orgId).memberUsage({ orgId, userId: bob }, month, null, [alice, bob], now);
    expect(usageRes.ok).toBe(true);
    if (usageRes.ok) {
      const aliceEntry = usageRes.value.members.find((m) => m.userId === alice)!;
      const bobEntry = usageRes.value.members.find((m) => m.userId === bob)!;
      // Alice kept pre-reassignment usage: yesterday (2? or same-month 2) + today baseline (2).
      // Bob receives ONLY post-reassignment delta today (+3 credits) + live awake session (2 credits) = 5 credits!
      const expectedAliceBefore = today.slice(0, 7) === yesterday.slice(0, 7) ? 4 : 2;
      expect(aliceEntry.credits).toBe(expectedAliceBefore);
      expect(bobEntry.credits).toBeGreaterThanOrEqual(5);
    }

    // Set Bob's cap to 3 (below Bob's 5 ongoing credits) -> sleeping session cannot wake via orgWakeSession, wakeSession, orgRetrySession, retrySession, or autoWake!
    await runInDurableObject(orgStub(orgId), async (instance) => {
      const acct = instance as unknown as OrgCloudAccount & {
        sessions: Map<string, SessionRecord>;
        saveSession(s: SessionRecord): Promise<void>;
      };
      const s = acct.sessions.get(chatId)!;
      s.state = "sleeping";
      s.awakeSince = undefined;
      await acct.saveSession(s);
    });
    await orgStub(orgId).setMemberCap({ orgId, userId: bob }, bob, 3, null, month, [alice, bob], now);

    // Note: even after sleeping, bob has 3 credits from today's post-reassignment metered usage, hitting cap 3!
    expect(await orgStub(orgId).orgWakeSession({ orgId, userId: bob }, chatId, {})).toMatchObject({
      ok: false,
      status: 402,
      error: "member_spend_cap_exceeded"
    });
    expect(await orgStub(orgId).wakeSession({ orgId, userId: bob }, chatId, {})).toMatchObject({
      ok: false,
      status: 402,
      error: "member_spend_cap_exceeded"
    });
    expect(
      await orgStub(orgId).orgRetrySession({ orgId, userId: bob }, chatId, "https://edge.test", {})
    ).toMatchObject({
      ok: false,
      status: 402,
      error: "member_spend_cap_exceeded"
    });
    expect(
      await orgStub(orgId).retrySession({ orgId, userId: bob }, chatId, "https://edge.test")
    ).toMatchObject({
      ok: false,
      status: 402,
      error: "member_spend_cap_exceeded"
    });
    expect(await orgStub(orgId).autoWake({ orgId, userId: bob }, deviceId, "https://edge.test")).toBe(false);
  });
});
