import { env, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, FRAME } from "../../src/chat-frames";
import type { Env } from "../../src/env";
import { orgCloudAccountName } from "../../src/cloud/policy";
import type { OrgCloudAccount } from "../../src/cloud/org-cloud-account";
import { addCredits, ensureMeteringTables } from "../../src/cloud/metering";
import worker from "./fixture";

const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;
const makeCtx = (): ExecutionContext => ({
  waitUntil: () => {},
  passThroughOnException: () => {},
  props: {}
});

const workosControl = (path: "__users" | "__memberships" | "__orgs", body: unknown) =>
  fetch(`https://api.workos.com/${path}`, { method: "POST", body: JSON.stringify(body) }).then(
    (r) => r.json() as Promise<Record<string, string>>
  );

const directory = () => env.USER_DIRECTORY!.get(env.USER_DIRECTORY!.idFromName("users1"));

const seedOrgMembers = async (
  orgId: string,
  members: Array<{ userId: string; role: "admin" | "member" }>
) => {
  await workosControl("__orgs", { id: orgId, name: `Org ${orgId}` });
  const now = new Date().toISOString();
  await directory().upsertOrganization({
    id: orgId,
    name: `Org ${orgId}`,
    external_id: null,
    domains: [],
    created_at: now,
    updated_at: now
  });
  for (const m of members) {
    await workosControl("__users", {
      id: m.userId,
      email: `${m.userId}@example.net`,
      email_verified: true,
      first_name: m.userId,
      last_name: "Test"
    });
    await workosControl("__memberships", {
      user_id: m.userId,
      organization_id: orgId,
      role: m.role,
      email: `${m.userId}@example.net`,
      organization_name: `Org ${orgId}`
    });
    await directory().upsertMembership({
      id: `om_${m.userId}_${orgId}`,
      organization_id: orgId,
      user_id: m.userId,
      role: m.role,
      status: "active",
      created_at: now,
      updated_at: now
    });
  }
};

const callWithEnv = (
  customEnv: Partial<Env>,
  method: string,
  path: string,
  token: string,
  body?: unknown,
  extraHeaders: Record<string, string> = {}
) => {
  const testEnv = { ...(env as unknown as Env), ...customEnv };
  return worker.fetch(
    new Request(`https://edge.test${path}`, {
      method,
      headers: {
        authorization: `Bearer ${token}`,
        ...(body !== undefined ? { "content-type": "application/json" } : {}),
        ...extraHeaders
      },
      ...(body !== undefined ? { body: typeof body === "string" ? body : JSON.stringify(body) } : {})
    }),
    testEnv,
    makeCtx()
  );
};

const wsPair = async (res: Response) => {
  expect(res.status).toBe(101);
  const ws = res.webSocket!;
  ws.accept();
  ws.binaryType = "arraybuffer";
  const messages: unknown[] = [];
  const frames: Array<{ type: number; header: Record<string, unknown> }> = [];
  ws.addEventListener("message", (evt) => {
    if (typeof evt.data === "string") {
      try {
        messages.push(JSON.parse(evt.data));
      } catch {
      }
    } else if (evt.data instanceof ArrayBuffer) {
      const f = decodeFrame(new Uint8Array(evt.data));
      if (f) frames.push({ type: f.type, header: f.header });
    }
  });
  return { ws, messages, frames };
};

describe("staged rollout feature flags and non-destructive enforcement", () => {
  it("reports feature flags across GET /auth/orgs, GET /org/:orgId/policies, OrgRoom WS hello, and GET /cloud/org/:orgId", async () => {
    const orgId = newId("org_flags");
    const otherOrg = newId("org_other");
    const alice = newId("user_alice");
    await seedOrgMembers(orgId, [{ userId: alice, role: "admin" }]);
    await seedOrgMembers(otherOrg, [{ userId: alice, role: "member" }]);

    const customEnv: Partial<Env> = {
      AUTH_MODE: "dev",
      WORKOS_API_KEY: "sk_test",
      ORG_MULTIPLAYER_ACCESS: `${orgId}`,
      ORG_DRIVING_ACCESS: "none",
      ORG_CLOUD_ACCESS: `user_someone_else, ${alice}`,
      ORG_CATALOG_ACCESS: "off"
    };

    const orgsRes = await callWithEnv(customEnv, "GET", "/auth/orgs", `${alice}@${orgId}`);
    expect(orgsRes.status).toBe(200);
    const orgsBody = (await orgsRes.json()) as {
      orgs: Array<{ organizationId: string; features: Record<string, boolean> }>;
      features: Record<string, boolean>;
    };
    expect(orgsBody.features).toEqual({
      multiplayer: true,
      driving: false,
      orgCloud: true,
      orgCatalog: false
    });
    expect(orgsBody.orgs.find((o) => o.organizationId === orgId)?.features).toEqual({
      multiplayer: true,
      driving: false,
      orgCloud: true,
      orgCatalog: false
    });
    expect(orgsBody.orgs.find((o) => o.organizationId === otherOrg)?.features).toEqual({
      multiplayer: false,
      driving: false,
      orgCloud: true,
      orgCatalog: false
    });

    const policiesRes = await callWithEnv(customEnv, "GET", `/org/${orgId}/policies`, `${alice}@${orgId}`);
    expect(policiesRes.status).toBe(200);
    expect(await policiesRes.json()).toMatchObject({
      features: { multiplayer: true, driving: false, orgCloud: true, orgCatalog: false }
    });

    const helloConn = await wsPair(
      await callWithEnv(customEnv, "GET", `/org/${orgId}/ws`, `${alice}@${orgId}`, undefined, {
        upgrade: "websocket"
      })
    );
    await expect.poll(() => helloConn.messages.length).toBeGreaterThan(0);
    expect(helloConn.messages[0]).toMatchObject({
      type: "hello",
      features: { multiplayer: true, driving: false, orgCloud: true, orgCatalog: false }
    });
    helloConn.ws.close();

    const cloudRes = await callWithEnv(customEnv, "GET", `/cloud/org/${orgId}`, `${alice}@${orgId}`);
    expect(cloudRes.status).toBe(200);
    expect(await cloudRes.json()).toMatchObject({
      features: { multiplayer: true, driving: false, orgCloud: true, orgCatalog: false }
    });
  });

  it("enforces multiplayer == false non-destructively while blocking new shares, additions, and child auto-shares", async () => {
    const orgId = newId("org_mp");
    const owner = newId("user_owner");
    const bob = newId("user_bob");
    const carol = newId("user_carol");
    await seedOrgMembers(orgId, [
      { userId: owner, role: "admin" },
      { userId: bob, role: "member" },
      { userId: carol, role: "member" }
    ]);
    const ownerTok = `${owner}@${orgId}`;
    const bobTok = `${bob}@${orgId}`;
    const existingChat = newId("chat_existing");
    const newChat = newId("chat_new");
    const childChat = newId("chat_child");

    // Seed existing share and shared attachment BEFORE rollout toggle off.
    expect(
      (
        await callWithEnv({}, "PUT", `/org/${orgId}/shares/${existingChat}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "laptop-1",
          members: [{ userId: bob, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await callWithEnv({}, "PUT", `/blob/${existingChat}/attachments/att1`, ownerTok, "hello", {
          "content-length": "5"
        })
      ).status
    ).toBe(200);

    // Toggle ORG_MULTIPLAYER_ACCESS off (and attempt header spoof!).
    const disabledEnv: Partial<Env> = {
      ORG_MULTIPLAYER_ACCESS: "none",
      ORG_DRIVING_ACCESS: "everyone"
    };
    const spoofFeatures = JSON.stringify({
      multiplayer: true,
      driving: true,
      orgCloud: true,
      orgCatalog: true
    });
    const spoofHeader = {
      "x-cielon-org-features": spoofFeatures,
      "x-zeron-org-features": spoofFeatures
    };

    // 1. Creating NEW share is blocked (even with spoofed header).
    const createNew = await callWithEnv(
      disabledEnv,
      "PUT",
      `/org/${orgId}/shares/${newChat}`,
      ownerTok,
      { hostKind: "local", hostDeviceId: "laptop-1", members: [{ userId: bob, role: "viewer" }] },
      spoofHeader
    );
    expect(createNew.status).toBe(403);
    expect(await createNew.json()).toEqual({ error: "feature_disabled", feature: "multiplayer" });

    // 2. Adding a new recipient to an existing share via PUT or POST /members is blocked.
    const addViaPut = await callWithEnv(
      disabledEnv,
      "PUT",
      `/org/${orgId}/shares/${existingChat}`,
      ownerTok,
      {
        hostKind: "local",
        hostDeviceId: "laptop-1",
        members: [
          { userId: bob, role: "viewer" },
          { userId: carol, role: "viewer" }
        ]
      }
    );
    expect(addViaPut.status).toBe(403);
    expect(await addViaPut.json()).toEqual({ error: "feature_disabled", feature: "multiplayer" });

    const addViaPost = await callWithEnv(
      disabledEnv,
      "POST",
      `/org/${orgId}/shares/${existingChat}/members`,
      ownerTok,
      { userId: carol, role: "viewer" }
    );
    expect(addViaPost.status).toBe(403);
    expect(await addViaPost.json()).toEqual({ error: "feature_disabled", feature: "multiplayer" });

    // 3. Child-chat auto-sharing is blocked.
    const addChild = await callWithEnv(
      disabledEnv,
      "POST",
      `/org/${orgId}/shares/children`,
      ownerTok,
      { childChatId: childChat, parentChatId: existingChat }
    );
    expect(addChild.status).toBe(403);
    expect(await addChild.json()).toEqual({ error: "feature_disabled", feature: "multiplayer" });

    // 4. Non-destructive rollback: reads, owner attachment read, member removal, and DELETE share all succeed!
    expect((await callWithEnv(disabledEnv, "GET", `/org/${orgId}/shares/${existingChat}`, bobTok)).status).toBe(200);
    const ownerBlob = await callWithEnv(disabledEnv, "GET", `/blob/${existingChat}/attachments/att1`, ownerTok);
    expect(ownerBlob.status).toBe(200);
    await ownerBlob.body?.cancel();

    expect(
      (await callWithEnv(disabledEnv, "DELETE", `/org/${orgId}/shares/${existingChat}/members/${bob}`, ownerTok)).status
    ).toBe(200);
    expect((await callWithEnv(disabledEnv, "DELETE", `/org/${orgId}/shares/${existingChat}`, ownerTok)).status).toBe(200);
  });

  it("enforces driving == false on driver share fields and non-owner driver WS/commands while allowing viewers and Team Notes", async () => {
    const orgId = newId("org_drv");
    const owner = newId("user_owner");
    const driver = newId("user_drv");
    const viewer = newId("user_vw");
    await seedOrgMembers(orgId, [
      { userId: owner, role: "admin" },
      { userId: driver, role: "member" },
      { userId: viewer, role: "member" }
    ]);
    const ownerTok = `${owner}@${orgId}`;
    const driverTok = `${driver}@${orgId}`;
    const viewerTok = `${viewer}@${orgId}`;
    const chatId = newId("chat_drv");
    const hostDev = `mac-${crypto.randomUUID().slice(0, 8)}`;

    // Seed driver share while enabled, and keep an open driver WS across toggle off.
    expect((await callWithEnv({}, "PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { members: [{ userId: driver }] })).status).toBe(200);
    expect(
      (
        await callWithEnv({}, "PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "local", confirmLocalDriver: true,
          hostDeviceId: hostDev,
          members: [
            { userId: driver, role: "driver" },
            { userId: viewer, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    const noDriveEnv: Partial<Env> = {
      ORG_MULTIPLAYER_ACCESS: "everyone",
      ORG_DRIVING_ACCESS: "0"
    };

    // Blocking driver share parameters & opt-ins.
    for (const badBody of [
      { hostKind: "local", orgRole: "driver" },
      { hostKind: "local", members: [{ userId: driver, role: "driver" }] },
      { hostKind: "local", localWriteOptIn: true },
      { hostKind: "local", localTerminalOptIn: true }
    ]) {
      const res = await callWithEnv(noDriveEnv, "PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, badBody);
      expect(res.status).toBe(403);
      expect(await res.json()).toEqual({ error: "feature_disabled", feature: "driving" });
    }

    // Blocking non-owner driver WS/HTTP writes/commands on ChatRoom and device-link.
    const drvChatWs = await callWithEnv(noDriveEnv, "GET", `/chat2/${chatId}/ws?device=drv1`, driverTok, undefined, {
      upgrade: "websocket"
    });
    expect(drvChatWs.status).toBe(403);
    expect(await drvChatWs.json()).toEqual({ error: "feature_disabled", feature: "driving" });

    const drvHttpRow = await callWithEnv(noDriveEnv, "POST", `/chat2/${chatId}/rows?device=drv1&batchId=b1`, driverTok, "x");
    expect(drvHttpRow.status).toBe(403);
    expect(await drvHttpRow.json()).toEqual({ error: "feature_disabled", feature: "driving" });

    const drvCmdAuthor = await callWithEnv(noDriveEnv, "POST", `/chat2/${chatId}/command-authors`, driverTok, {
      commandId: "cmd-1"
    });
    expect(drvCmdAuthor.status).toBe(403);
    expect(await drvCmdAuthor.json()).toEqual({ error: "feature_disabled", feature: "driving" });

    const drvDeviceWs = await callWithEnv(
      noDriveEnv,
      "GET",
      `/org/${orgId}/device/${hostDev}/ws?role=client&chatId=${chatId}`,
      driverTok,
      undefined,
      { upgrade: "websocket" }
    );
    expect(drvDeviceWs.status).toBe(403);
    expect(await drvDeviceWs.json()).toEqual({ error: "feature_disabled", feature: "driving" });

    // Owner WS & device access STAY ALLOWED even with driving == false.
    const ownerChatWs = await wsPair(
      await callWithEnv(noDriveEnv, "GET", `/chat2/${chatId}/ws?device=${hostDev}`, ownerTok, undefined, {
        upgrade: "websocket"
      })
    );
    ownerChatWs.ws.close();

    // Viewer share WS + Team Notes STAY ALLOWED.
    const vwChatWs = await wsPair(
      await callWithEnv(noDriveEnv, "GET", `/chat2/${chatId}/ws?device=vw1`, viewerTok, undefined, {
        upgrade: "websocket"
      })
    );
    const helloBytes = encodeFrame(FRAME.hello, { device: "vw1" });
    vwChatWs.ws.send(helloBytes.buffer.slice(helloBytes.byteOffset, helloBytes.byteOffset + helloBytes.byteLength) as ArrayBuffer);
    await expect.poll(() => vwChatWs.frames.some((f) => f.type === FRAME.state)).toBe(true);
    vwChatWs.ws.close();

    const noteRes = await callWithEnv(noDriveEnv, "POST", `/chat2/${chatId}/comments`, viewerTok, {
      id: "note-1",
      body: "viewer note ok",
      mentions: []
    });
    expect(noteRes.status).toBe(200);

    // Downgrading driver -> viewer and removing drivers STAY ALLOWED.
    const downgrade = await callWithEnv(noDriveEnv, "POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
      userId: driver,
      role: "viewer"
    });
    expect(downgrade.status).toBe(200);
    expect(
      (await callWithEnv(noDriveEnv, "DELETE", `/org/${orgId}/shares/${chatId}/members/${driver}`, ownerTok)).status
    ).toBe(200);
  });

  it("enforces orgCloud == false on new sessions and Org Vault writes while allowing reads, sleep/delete, and revocations", async () => {
    const orgId = newId("org_oc");
    const admin = newId("user_admin");
    await seedOrgMembers(orgId, [{ userId: admin, role: "admin" }]);
    const adminTok = `${admin}@${orgId}`;
    const chatId = newId("chat_oc");

    // Enable and seed one Org Cloud session while enabled.
    await runInDurableObject(
      env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgId))),
      (instance) => {
        const sql = (instance as unknown as { sql(): SqlStorage }).sql();
        ensureMeteringTables(sql);
        addCredits(sql, { at: Date.now(), credits: 500, reason: "seed" });
      }
    );
    expect((await callWithEnv({}, "POST", `/cloud/org/${orgId}/enable`, adminTok, {})).status).toBe(200);
    const created = await callWithEnv({}, "POST", `/cloud/org/${orgId}/sessions`, adminTok, {
      chatId,
      spaceId: "sp1",
      repo: { fullName: "acme/app", cloneUrl: "https://github.com/acme/app.git", defaultBranch: "main" }
    });
    expect(created.status).toBe(200);
    expect(
      (
        await callWithEnv({}, "PUT", `/vault/org/${orgId}/credentials/anthropic-key`, adminTok, {
          material: { key: "sk-ant-api03-test-0123456789" },
          authorizedDevices: []
        })
      ).status
    ).toBe(200);

    const noCloudEnv: Partial<Env> = { ORG_CLOUD_ACCESS: "false" };
    const noneCloudEnv: Partial<Env> = { ORG_CLOUD_ACCESS: "none" };

    // Blocked when orgCloud == false: new session, enable, explicit wake (wake !== false), retry, Org Vault writes/grants.
    const newSess = await callWithEnv(noCloudEnv, "POST", `/cloud/org/${orgId}/sessions`, adminTok, {
      chatId: newId("chat_oc2"),
      spaceId: "sp1",
      repo: { fullName: "acme/app", cloneUrl: "https://github.com/acme/app.git", defaultBranch: "main" }
    });
    expect(newSess.status).toBe(403);
    expect(await newSess.json()).toEqual({ error: "feature_disabled", feature: "orgCloud" });

    const reEnable = await callWithEnv(noCloudEnv, "POST", `/cloud/org/${orgId}/enable`, adminTok, {});
    expect(reEnable.status).toBe(403);
    expect(await reEnable.json()).toEqual({ error: "feature_disabled", feature: "orgCloud" });

    for (const disabledCloudEnv of [noCloudEnv, noneCloudEnv]) {
      const wakeRes = await callWithEnv(disabledCloudEnv, "POST", `/cloud/org/${orgId}/sessions/${chatId}/wake`, adminTok, {});
      expect(wakeRes.status).toBe(403);
      expect(await wakeRes.json()).toEqual({ error: "feature_disabled", feature: "orgCloud" });

      const wakeTrueRes = await callWithEnv(disabledCloudEnv, "POST", `/cloud/org/${orgId}/sessions/${chatId}/wake`, adminTok, {
        wake: true
      });
      expect(wakeTrueRes.status).toBe(403);
      expect(await wakeTrueRes.json()).toEqual({ error: "feature_disabled", feature: "orgCloud" });

      const retryRes = await callWithEnv(disabledCloudEnv, "POST", `/cloud/org/${orgId}/sessions/${chatId}/retry`, adminTok, {});
      expect(retryRes.status).toBe(403);
      expect(await retryRes.json()).toEqual({ error: "feature_disabled", feature: "orgCloud" });
    }

    // Non-destructive wake: false (no wake) stays allowed when orgCloud == false.
    expect(
      (await callWithEnv(noneCloudEnv, "POST", `/cloud/org/${orgId}/sessions/${chatId}/wake`, adminTok, { wake: false })).status
    ).toBe(200);

    for (const [method, path, body] of [
      ["PUT", `/vault/org/${orgId}/credentials/claude`, { material: { apiKey: "sk" }, authorizedDevices: [] }],
      ["PATCH", `/vault/org/${orgId}/credentials/claude`, { authorizedDevices: [] }],
      ["POST", `/vault/org/${orgId}/grant`, { provider: "claude", deviceId: "dev1", ts: 1, sig: "abc" }],
      ["POST", `/vault/org/${orgId}/devices/enroll`, { deviceId: "dev1", kind: "laptop", publicKey: "abc" }]
    ] as const) {
      const r = await callWithEnv(noCloudEnv, method, path, adminTok, body);
      expect(r.status, `${method} ${path}`).toBe(403);
      expect(await r.json()).toEqual({ error: "feature_disabled", feature: "orgCloud" });
    }

    // Allowed when orgCloud == false / none: status/usage reads, sleep/delete, vault revocations/disconnects.
    expect((await callWithEnv(noneCloudEnv, "GET", `/cloud/org/${orgId}`, adminTok)).status).toBe(200);
    expect((await callWithEnv(noneCloudEnv, "GET", `/cloud/org/${orgId}/usage`, adminTok)).status).toBe(200);
    expect((await callWithEnv(noneCloudEnv, "GET", `/cloud/org/${orgId}/sessions`, adminTok)).status).toBe(200);
    expect((await callWithEnv(noneCloudEnv, "POST", `/cloud/org/${orgId}/sessions/${chatId}/sleep`, adminTok, {})).status).toBe(200);
    expect((await callWithEnv(noneCloudEnv, "DELETE", `/cloud/org/${orgId}/sessions/${chatId}`, adminTok)).status).toBe(200);
    expect((await callWithEnv(noCloudEnv, "GET", `/vault/org/${orgId}`, adminTok)).status).toBe(200);
    expect((await callWithEnv(noCloudEnv, "POST", `/vault/org/${orgId}/devices/dev1/revoke`, adminTok, {})).status).toBe(200);
    expect((await callWithEnv(noCloudEnv, "DELETE", `/vault/org/${orgId}/credentials/claude`, adminTok)).status).toBe(200);
  });

  it("enforces orgCatalog == false on publishing and adding signing keys while allowing listing, key revocation, and deletion", async () => {
    const orgId = newId("org_cat");
    const admin = newId("user_admin");
    await seedOrgMembers(orgId, [{ userId: admin, role: "admin" }]);
    const adminTok = `${admin}@${orgId}`;

    const noCatalogEnv: Partial<Env> = { ORG_CATALOG_ACCESS: "none" };

    const addKey = await callWithEnv(noCatalogEnv, "POST", `/org/${orgId}/signing-keys`, adminTok, {
      key: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    });
    expect(addKey.status).toBe(403);
    expect(await addKey.json()).toEqual({ error: "feature_disabled", feature: "orgCatalog" });

    const publish = await callWithEnv(noCatalogEnv, "POST", `/org/${orgId}/catalog`, adminTok, {});
    expect(publish.status).toBe(403);
    expect(await publish.json()).toEqual({ error: "feature_disabled", feature: "orgCatalog" });

    // Listing, revoking signing key (returns 404 unknown_key instead of 403 feature_disabled), and deleting catalog items are allowed.
    expect((await callWithEnv(noCatalogEnv, "GET", `/org/${orgId}/signing-keys`, adminTok)).status).toBe(200);
    expect((await callWithEnv(noCatalogEnv, "GET", `/org/${orgId}/catalog`, adminTok)).status).toBe(200);
    expect(
      (
        await callWithEnv(
          noCatalogEnv,
          "DELETE",
          `/org/${orgId}/signing-keys/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA`,
          adminTok
        )
      ).status
    ).toBe(404);
    const delCat = await callWithEnv(noCatalogEnv, "DELETE", `/org/${orgId}/catalog/plugin/missing/1.0.0`, adminTok);
    expect(delCat.status).toBe(404);
    expect(await delCat.json()).toEqual({ error: "not_found" });
  });
});
