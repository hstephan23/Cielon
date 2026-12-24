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
import { boatControl, boatState, call, CURRENT_CLIENT, enroll, enrollCodeFor, REPO, runnerKey, runnerToken } from "./cloud-helpers";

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
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, `Bearer ${alice}@${orgId}`)).json()) as {
            sessions: { chatId: string; state: string; needsAdminTransfer?: boolean }[];
          }).sessions.find((s) => s.chatId === chatId),
        { timeout: 15_000, interval: 50 }
      )
      .toMatchObject({ state: "sleeping", needsAdminTransfer: true });

    // Wake, retry, and autoWake MUST fail gracefully while needsAdmin is set.
    const wakeBlocked = await orgStub(orgId).orgWakeSession({ orgId, userId: alice }, chatId, {});
    expect(wakeBlocked).toMatchObject({ ok: false, status: 409, error: "needs_admin" });
    const retryBlocked = await orgStub(orgId).retrySession({ orgId, userId: alice }, chatId, "https://edge.test");
    expect(retryBlocked).toMatchObject({ ok: false, status: 409, error: "needs_admin" });
    expect(await orgStub(orgId).autoWake({ orgId, userId: newAdmin }, deviceId, "https://edge.test")).toBe(false);

    // Assign to newly promoted admin -> clears needsAdmin and wake succeeds!
    const assigned = await orgStub(orgId).reassignUserSessions(alice, newAdmin);
    expect(assigned.reassigned).toBe(1);
    expect(assigned.frozen).toBe(0);

    const wakeOk = await orgStub(orgId).orgWakeSession({ orgId, userId: newAdmin }, chatId, {});
    expect(wakeOk.ok).toBe(true);
  });

  it("preserves createdByUserId history while attributing ongoing usage to the creator and enforcing spend limits consistently", async () => {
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

    // Check createdByUserId preserved as alice after the ownership transfer:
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
      const priorCredits = today.slice(0, 7) === yesterday.slice(0, 7) ? 4 : 2;
      expect(aliceEntry.credits).toBeGreaterThanOrEqual(priorCredits + 5);
      expect(bobEntry.credits).toBe(0);
    }

    // Every wake path must enforce the original creator's cap even after transfer.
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
    await orgStub(orgId).setMemberCap({ orgId, userId: bob }, alice, 3, null, month, [alice, bob], now);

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

  it("allows beginFresh/retry on a data_expired OrgCloud session to re-enroll a new Ed25519 key in Vault (isAdmin: true)", async () => {
    const orgId = newId("org_fresh");
    const admin = newId("user_admin");
    const member = newId("user_member");
    const adminTok = `Bearer ${admin}@${orgId}`;
    const memberTok = `Bearer ${member}@${orgId}`;
    const chatId = newId("chat_fresh");
    await seedMember(orgId, admin, "admin");
    await seedMember(orgId, member, "member");

    await runInDurableObject(orgStub(orgId), (instance) => {
      const sql = (instance as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      addCredits(sql, { at: Date.now(), credits: 500, reason: "seed" });
    });
    expect((await call("POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);

    // Non-admin org member creates an org cloud session and enrolls key K1.
    const createRes = await call("POST", `/cloud/org/${orgId}/sessions`, memberTok, {
      chatId,
      spaceId: "sp1",
      repo: REPO
    });
    expect(createRes.status).toBe(200);
    const { deviceId } = (await createRes.json()) as { deviceId: string };
    const code1 = await enrollCodeFor(deviceId);
    const key1 = await runnerKey();
    expect((await enroll({ orgId, userId: member }, deviceId, code1, key1.publicKey)).status).toBe(200);

    const readSession = async () =>
      (
        (await (await call("GET", `/cloud/org/${orgId}/sessions`, memberTok, undefined, CURRENT_CLIENT)).json()) as {
          sessions: { chatId: string; state: string; sandbox?: { id: string } }[];
        }
      ).sessions.find((s) => s.chatId === chatId);

    await expect.poll(async () => (await readSession())?.state, { timeout: 15_000, interval: 50 }).toBe("ready");
    const firstSandboxId = (await readSession())!.sandbox!.id;

    // Sleep and expire the sandbox snapshot so waking transitions the session to data_expired.
    expect((await call("POST", `/cloud/org/${orgId}/sessions/${chatId}/sleep`, memberTok, {})).status).toBe(200);
    await expect.poll(async () => (await readSession())?.state, { timeout: 15_000, interval: 50 }).toBe("sleeping");
    await boatControl("__set", { sandboxId: firstSandboxId, dataExpiredAt: new Date(Date.now() - 60_000).toISOString() });
    expect((await call("POST", `/cloud/org/${orgId}/sessions/${chatId}/wake`, memberTok, {})).status).toBe(200);
    await expect.poll(async () => (await readSession())?.state, { timeout: 15_000, interval: 50 }).toBe("data_expired");

    // Retry triggers beginFresh() preserving the same deviceId with a replacement VM and new Ed25519 key K2.
    const retryRes = await call("POST", `/cloud/org/${orgId}/sessions/${chatId}/retry`, memberTok, {});
    expect(retryRes.status).toBe(200);

    let secondSandboxId: string | undefined;
    await expect
      .poll(async () => {
        const s = await readSession();
        secondSandboxId = s?.sandbox?.id && s.sandbox.id !== firstSandboxId ? s.sandbox.id : undefined;
        return secondSandboxId;
      }, { timeout: 15_000, interval: 50 })
      .toBeTruthy();

    const replacementSandbox = (await boatState()).sandboxes.find((s) => s.id === secondSandboxId)!;
    const code2 = replacementSandbox.env.ZERON_RUNNER_ENROLL!.split(".").at(-1)!;
    expect(code2).not.toBe(code1);
    const key2 = await runnerKey();

    // Enforce real VaultDevices.enroll semantics directly on OrgCloudAccount's VAULT binding:
    // an already-enrolled unowned (ownerUserId == null) org cloud device MUST reject key rotation
    // with 403 forbidden unless caller.isAdmin === true!
    const enrollResult = await runInDurableObject(orgStub(orgId), async (instance) => {
      const acct = instance as unknown as OrgCloudAccount & { env: Env };
      const origEnv = acct.env;
      const recordedCallers: unknown[] = [];
      const strictVault = {
        enrollDevice: async (
          caller: { userId: string; orgId: string; kind: string; scope?: string; isAdmin?: boolean },
          req: { deviceId: string; kind: string; publicKey: string; ownerUserId?: string }
        ) => {
          recordedCallers.push(caller);
          const isAdmin = caller.scope === "personal" ? true : caller.isAdmin === true;
          // Device was previously enrolled with owner_user_id = NULL and public_key = key1.publicKey
          if (!isAdmin && req.publicKey !== key1.publicKey) {
            return {
              ok: false as const,
              error: "forbidden" as const,
              message: "cannot modify or claim an unowned device",
              status: 403
            };
          }
          return origEnv.VAULT!.enrollDevice(caller as never, req as never);
        }
      };
      acct.env = new Proxy(origEnv, {
        get(target, prop, receiver) {
          if (prop === "VAULT") return strictVault;
          return Reflect.get(target, prop, receiver);
        }
      });
      try {
        const res = await acct.enroll({
          orgId,
          userId: member,
          deviceId,
          code: code2,
          publicKey: key2.publicKey
        });
        return { res, recordedCallers };
      } finally {
        acct.env = origEnv;
      }
    });

    expect(enrollResult.res.ok).toBe(true);
    expect(enrollResult.recordedCallers).toEqual([
      { userId: member, orgId, kind: "user", scope: "org", isAdmin: true }
    ]);

    await expect.poll(async () => (await readSession())?.state, { timeout: 15_000, interval: 50 }).toBe("ready");
    // New Ed25519 key K2 mints a valid runner JWT on the recovered deviceId.
    const tok = await runnerToken({ orgId, userId: member }, deviceId, key2);
    expect(tok).toBeTruthy();
  });
});
