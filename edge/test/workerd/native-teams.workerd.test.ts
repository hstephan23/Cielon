import { env } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import worker from "./fixture";
import { b64urlEncode } from "../../src/cloud/crypto";
import type { Env } from "../../src/env";
import {
  deriveNativeUserId,
  deviceCertMessage,
  nativeDeviceRevokeMessage,
  nativeStepUpMessage,
  nativeTokenMessage,
  type DeviceDelegationCert,
  type NativeDeviceTier
} from "../../src/native-auth";

const nativeEnv = (overrides: Partial<Env> = {}): Env =>
  ({
    ...(env as unknown as Env),
    AUTH_MODE: "native",
    WORKOS_API_KEY: undefined,
    WORKOS_CLIENT_ID: undefined,
    ORG_MULTIPLAYER_ACCESS: "everyone",
    ORG_DRIVING_ACCESS: "everyone",
    ...overrides
  }) as Env;

const ctx = { waitUntil: () => {}, passThroughOnException: () => {} } as unknown as ExecutionContext;

interface KeyHandle {
  pub: string;
  sign: (message: string) => Promise<string>;
}

const genEd25519 = async (): Promise<KeyHandle> => {
  const pair = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
  const pub = b64urlEncode(new Uint8Array((await crypto.subtle.exportKey("raw", pair.publicKey)) as ArrayBuffer));
  const sign = async (message: string) =>
    b64urlEncode(
      new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, pair.privateKey, new TextEncoder().encode(message)))
    );
  return { pub, sign };
};

interface TestIdentity {
  userId: string;
  root: KeyHandle;
  createDevice: (deviceId: string, tier?: NativeDeviceTier, name?: string) => Promise<TestDevice>;
}

interface TestDevice {
  userId: string;
  deviceId: string;
  key: KeyHandle;
  cert: DeviceDelegationCert;
  certSig: string;
  root: KeyHandle;
}

const createIdentity = async (): Promise<TestIdentity> => {
  const root = await genEd25519();
  const userId = (await deriveNativeUserId(root.pub))!;
  const createDevice = async (
    deviceId: string,
    tier: NativeDeviceTier = "full",
    deviceName = "Laptop"
  ): Promise<TestDevice> => {
    const key = await genEd25519();
    const cert: DeviceDelegationCert = {
      v: 1,
      userId,
      rootPubKey: root.pub,
      deviceId,
      devicePubKey: key.pub,
      issuedAt: Date.now(),
      tier,
      deviceName,
      platform: "macos"
    };
    const certSig = await root.sign(deviceCertMessage(cert));
    return { userId, deviceId, key, cert, certSig, root };
  };
  return { userId, root, createDevice };
};

const api = async (
  e: Env,
  method: string,
  path: string,
  options: { token?: string; body?: unknown; headers?: Record<string, string> } = {}
) => {
  const headers: Record<string, string> = { ...(options.headers ?? {}) };
  if (options.token) headers.authorization = `Bearer ${options.token}`;
  if (options.body !== undefined) headers["content-type"] = "application/json";
  const res = await worker.fetch(
    new Request(`https://edge.cielon.test${path}`, {
      method,
      headers,
      ...(options.body !== undefined ? { body: JSON.stringify(options.body) } : {})
    }),
    e,
    ctx
  );
  const text = await res.text();
  let jsonBody: any = null;
  try {
    jsonBody = text ? JSON.parse(text) : null;
  } catch {
    jsonBody = text;
  }
  return { status: res.status, body: jsonBody, headers: res.headers };
};

const getChallenge = async (e: Env, purpose: "token" | "step_up" | "revoke_device" = "token"): Promise<string> => {
  const res = await api(e, "POST", "/auth/native/challenge", { body: { purpose } });
  expect(res.status).toBe(200);
  return res.body.nonce as string;
};

const mintToken = async (
  e: Env,
  dev: TestDevice,
  opts: { orgId?: string; profile?: { name?: string; title?: string } } = {}
) => {
  const nonce = await getChallenge(e, "token");
  const proof = await dev.key.sign(nativeTokenMessage(dev.userId, dev.deviceId, opts.orgId ?? "", nonce));
  return api(e, "POST", "/auth/native/token", {
    body: {
      cert: dev.cert,
      certSig: dev.certSig,
      nonce,
      proof,
      ...(opts.orgId ? { orgId: opts.orgId } : {}),
      ...(opts.profile ? { profile: opts.profile } : {})
    }
  });
};

const mintStepUp = async (e: Env, dev: TestDevice, token: string): Promise<string> => {
  const nonce = await getChallenge(e, "step_up");
  const proof = await dev.root.sign(nativeStepUpMessage(dev.userId, dev.deviceId, nonce));
  const res = await api(e, "POST", "/auth/native/step-up", {
    token,
    body: { nonce, proof }
  });
  expect(res.status).toBe(200);
  return res.body.stepUp.token as string;
};

describe("accountless native auth, teams, shareable invites & multiplayer (zero WorkOS)", () => {
  it("reports native auth mode on /health and rejects dev bearers", async () => {
    const e = nativeEnv();
    const health = await api(e, "GET", "/health");
    expect(health.status).toBe(200);
    expect(health.body).toEqual({ ok: true, auth: "native" });

    const devAttempt = await api(e, "GET", "/auth/orgs", { token: "alice@org_1" });
    expect(devAttempt.status).toBe(401);
  });

  it("authenticates via Ed25519 challenge-response, prevents replay, and edits profile without WorkOS", async () => {
    const e = nativeEnv();
    const alice = await createIdentity();
    const mac = await alice.createDevice("dev_mac_1", "full", "Alice MacBook");

    const nonce = await getChallenge(e, "token");
    const proof = await mac.key.sign(nativeTokenMessage(mac.userId, mac.deviceId, "", nonce));
    const first = await api(e, "POST", "/auth/native/token", {
      body: { cert: mac.cert, certSig: mac.certSig, nonce, proof, profile: { name: "Alice Rivera", title: "Staff" } }
    });
    expect(first.status).toBe(200);
    expect(first.body.user.id).toBe(alice.userId);
    expect(first.body.user.name).toBe("Alice Rivera");
    expect(first.body.user.email).toBeNull();
    expect(first.body.user.title).toBe("Staff");

    // Replaying the same challenge nonce must fail
    const replay = await api(e, "POST", "/auth/native/token", {
      body: { cert: mac.cert, certSig: mac.certSig, nonce, proof }
    });
    expect(replay.status).toBe(401);
    expect(replay.body.error).toBe("invalid_challenge");

    // GET & PATCH /auth/me without WorkOS
    const token = first.body.accessToken as string;
    const me = await api(e, "GET", "/auth/me", { token });
    expect(me.status).toBe(200);
    expect(me.body.name).toBe("Alice Rivera");

    const patched = await api(e, "PATCH", "/auth/me", {
      token,
      body: { name: "Alice Chen", title: "Principal" }
    });
    expect(patched.status).toBe(200);
    expect(patched.body.name).toBe("Alice Chen");
    expect(patched.body.title).toBe("Principal");

    // Polling legacy email invitations returns empty cleanly instead of 501
    const invs = await api(e, "GET", "/auth/invitations", { token });
    expect(invs.status).toBe(200);
    expect(invs.body).toEqual({ invitations: [] });
  });

  it("creates teams, shares invite links, enforces maxUses/revocation/approval, and supports full OrgRoom + ChatRoom multiplayer without WorkOS", async () => {
    const e = nativeEnv();
    const alice = await createIdentity();
    const bob = await createIdentity();
    const carol = await createIdentity();
    const dave = await createIdentity();

    const aliceMac = await alice.createDevice("dev_alice_mac", "full", "Alice Mac");
    const bobMac = await bob.createDevice("dev_bob_mac", "full", "Bob Mac");
    const carolPhone = await carol.createDevice("dev_carol_ios", "delegate", "Carol iPhone");
    const daveMac = await dave.createDevice("dev_dave_mac", "full", "Dave Mac");

    const aliceToken = (await mintToken(e, aliceMac, { profile: { name: "Alice" } })).body.accessToken as string;
    const bobToken = (await mintToken(e, bobMac, { profile: { name: "Bob" } })).body.accessToken as string;
    const carolToken = (await mintToken(e, carolPhone, { profile: { name: "Carol" } })).body.accessToken as string;
    const daveToken = (await mintToken(e, daveMac, { profile: { name: "Dave" } })).body.accessToken as string;

    // 1. Alice creates a team natively
    const created = await api(e, "POST", "/auth/orgs", { token: aliceToken, body: { name: "Acme Core" } });
    expect(created.status).toBe(200);
    const orgId = created.body.organizationId as string;
    expect(orgId).toMatch(/^org_/);

    // Rename team
    const renamed = await api(e, "PATCH", `/auth/orgs/${orgId}`, { token: aliceToken, body: { name: "Acme Builders" } });
    expect(renamed.status).toBe(200);
    expect(renamed.body.name).toBe("Acme Builders");

    // Bob cannot get a token scoped to Alice's team yet
    const bobDenied = await mintToken(e, bobMac, { orgId });
    expect(bobDenied.status).toBe(403);

    // 2. Alice creates a single-use invite link (maxUses: 1)
    const linkRes = await api(e, "POST", `/auth/orgs/${orgId}/invite-links`, {
      token: aliceToken,
      body: { role: "member", maxUses: 1, expiresInHours: 24 }
    });
    expect(linkRes.status).toBe(201);
    const inviteCode = linkRes.body.code as string;
    expect(linkRes.body.inviteUrl).toContain("cielon://join?edge=");

    // Bob previews the invite
    const preview = await api(e, "POST", "/auth/invites/preview", { token: bobToken, body: { code: inviteCode } });
    expect(preview.status).toBe(200);
    expect(preview.body.orgId).toBe(orgId);
    expect(preview.body.orgName).toBe("Acme Builders");
    expect(preview.body.memberCount).toBe(1);
    expect(preview.body.requireApproval).toBe(false);

    // Bob redeems the single-use invite
    const bobJoined = await api(e, "POST", "/auth/invites/redeem", { token: bobToken, body: { code: inviteCode } });
    expect(bobJoined.status).toBe(200);
    expect(bobJoined.body).toMatchObject({ ok: true, status: "joined", organizationId: orgId, role: "member" });

    // Carol tries to use the same single-use code -> 409 exhausted
    const exhausted = await api(e, "POST", "/auth/invites/redeem", { token: carolToken, body: { code: inviteCode } });
    expect(exhausted.status).toBe(409);
    expect(exhausted.body.error).toBe("exhausted");

    // 3. Approval-gated invite link: Carol knocks -> Alice approves
    const approvalLink = await api(e, "POST", `/auth/orgs/${orgId}/invite-links`, {
      token: aliceToken,
      body: { role: "member", requireApproval: true }
    });
    expect(approvalLink.status).toBe(201);
    const approvalCode = approvalLink.body.code as string;

    const carolKnock = await api(e, "POST", "/auth/invites/redeem", {
      token: carolToken,
      body: { code: approvalCode, displayName: "Carol Dev" }
    });
    expect(carolKnock.status).toBe(202);
    expect(carolKnock.body.status).toBe("pending");
    const requestId = carolKnock.body.requestId as string;

    const pendingList = await api(e, "GET", `/auth/orgs/${orgId}/join-requests`, { token: aliceToken });
    expect(pendingList.status).toBe(200);
    expect(pendingList.body.requests).toHaveLength(1);
    expect(pendingList.body.requests[0].userId).toBe(carol.userId);

    // Non-admin Bob cannot approve join requests
    const bobApprove = await api(e, "POST", `/auth/orgs/${orgId}/join-requests/${requestId}/approve`, {
      token: bobToken
    });
    expect(bobApprove.status).toBe(403);

    // Admin Alice approves Carol
    const approved = await api(e, "POST", `/auth/orgs/${orgId}/join-requests/${requestId}/approve`, {
      token: aliceToken
    });
    expect(approved.status).toBe(200);
    expect(approved.body.status).toBe("approved");

    // Revoking an invite link blocks further redeems
    const rev = await api(e, "DELETE", `/auth/orgs/${orgId}/invite-links/${approvalLink.body.invite.id}`, {
      token: aliceToken
    });
    expect(rev.status).toBe(200);
    const daveAttempt = await api(e, "POST", "/auth/invites/redeem", { token: daveToken, body: { code: approvalCode } });
    expect(daveAttempt.status).toBe(409);
    expect(daveAttempt.body.error).toBe("revoked");

    // 4. Member list works natively without WorkOS
    const members = await api(e, "GET", `/auth/orgs/${orgId}/members`, { token: bobToken });
    expect(members.status).toBe(200);
    expect(members.body.members.map((m: any) => m.userId).sort()).toEqual(
      [alice.userId, bob.userId, carol.userId].sort()
    );

    // 5. Full Multiplayer end-to-end (OrgRoom + ChatRoom + Team Notes) with zero WorkOS!
    const aliceOrgToken = (await mintToken(e, aliceMac, { orgId })).body.accessToken as string;
    const bobOrgToken = (await mintToken(e, bobMac, { orgId })).body.accessToken as string;
    const chatId = `chat_${crypto.randomUUID().replace(/-/g, "").slice(0, 12)}`;

    // Alice initializes & shares chat in OrgRoom to Bob as viewer
    const init = await api(e, "GET", `/chat2/${chatId}/stats`, { token: aliceOrgToken });
    expect(init.status).toBe(200);

    const share = await api(e, "PUT", `/org/${orgId}/shares/${chatId}`, {
      token: aliceOrgToken,
      body: {
        title: "Accountless Fix",
        hostDeviceId: aliceMac.deviceId,
        hostKind: "local",
        orgRole: "none",
        members: [{ userId: bob.userId, role: "viewer" }]
      }
    });
    expect(share.status).toBe(200);

    // Bob sees the shared chat in OrgRoom
    const bobShares = await api(e, "GET", `/org/${orgId}/shares`, { token: bobOrgToken });
    expect(bobShares.status).toBe(200);
    expect(bobShares.body.shares.some((s: any) => s.chatId === chatId && s.role === "viewer")).toBe(true);

    // Bob (viewer) cannot mutate CRDT rows (403)
    const bobRowWrite = await api(e, "POST", `/chat2/${chatId}/rows`, {
      token: bobOrgToken,
      body: { rows: [] }
    });
    expect(bobRowWrite.status).toBe(403);

    // Bob posts a Team Note (human-only comment) on the shared ChatRoom
    const note = await api(e, "POST", `/chat2/${chatId}/comments`, {
      token: bobOrgToken,
      body: { body: "Looks great without WorkOS!" }
    });
    expect(note.status).toBe(200);
    expect(note.body.comment.authorUserId).toBe(bob.userId);

    // Dave (non-member) is forbidden from OrgRoom & ChatRoom
    const daveOrgShares = await api(e, "GET", `/org/${orgId}/shares`, { token: daveToken });
    expect(daveOrgShares.status).toBe(403);
    const daveComment = await api(e, "POST", `/chat2/${chatId}/comments`, {
      token: daveToken,
      body: { body: "Intruder" }
    });
    expect(daveComment.status).toBe(403);

    // 6. Member removal immediately revokes OrgRoom + ChatRoom access, and role guards work
    const bobMember = members.body.members.find((m: any) => m.userId === bob.userId);
    const removed = await api(e, "DELETE", `/auth/orgs/${orgId}/members/${bobMember.id}`, { token: aliceToken });
    expect(removed.status).toBe(200);

    // Bob cannot re-mint an org token or access OrgRoom shares
    expect((await mintToken(e, bobMac, { orgId })).status).toBe(403);
    expect((await api(e, "GET", `/org/${orgId}/shares`, { token: bobOrgToken })).status).toBe(403);

    // Alice (only admin) cannot leave while Carol is still in the team
    const lastAdminLeave = await api(e, "POST", `/auth/orgs/${orgId}/leave`, { token: aliceToken });
    expect(lastAdminLeave.status).toBe(409);
    expect(lastAdminLeave.body.error).toBe("last_admin");

    // Carol leaves cleanly
    const carolLeave = await api(e, "POST", `/auth/orgs/${orgId}/leave`, { token: carolToken });
    expect(carolLeave.status).toBe(200);

    // Deleting the team requires native root-key step-up
    const delNoStepUp = await api(e, "DELETE", `/auth/orgs/${orgId}`, {
      token: aliceToken,
      body: { confirm: "Acme Builders" }
    });
    expect(delNoStepUp.status).toBe(403);
    expect(delNoStepUp.body.error).toBe("step_up_required");

    const stepUp = await mintStepUp(e, aliceMac, aliceToken);
    const deleted = await api(e, "DELETE", `/auth/orgs/${orgId}`, {
      token: aliceToken,
      body: { confirm: "Acme Builders", stepUp }
    });
    expect(deleted.status).toBe(200);
    expect((await api(e, "GET", "/auth/orgs", { token: aliceToken })).body.orgs).toEqual([]);
  });

  it("supports multi-device delegation under one cid_ identity and enforces root-only revocation", async () => {
    const e = nativeEnv();
    const alice = await createIdentity();
    const laptop = await alice.createDevice("dev_laptop", "full", "MacBook Pro");
    const phone = await alice.createDevice("dev_phone", "delegate", "iPhone 16");

    const laptopToken = (await mintToken(e, laptop, { profile: { name: "Alice" } })).body.accessToken as string;
    const phoneToken = (await mintToken(e, phone)).body.accessToken as string;

    // Both devices share the exact same cid_ userId and see the same teams
    const team = await api(e, "POST", "/auth/orgs", { token: laptopToken, body: { name: "Multi Device Team" } });
    expect(team.status).toBe(200);
    const orgId = team.body.organizationId as string;

    const phoneOrgs = await api(e, "GET", "/auth/orgs", { token: phoneToken });
    expect(phoneOrgs.status).toBe(200);
    expect(phoneOrgs.body.orgs.map((o: any) => o.organizationId)).toEqual([orgId]);

    const devices = await api(e, "GET", "/auth/native/devices", { token: laptopToken });
    expect(devices.status).toBe(200);
    expect(devices.body.devices.map((d: any) => d.deviceId).sort()).toEqual(["dev_laptop", "dev_phone"]);

    // Phone (holding only dev_sk, NOT root_sk) CANNOT forge step-up or revoke laptop
    const badNonce = await getChallenge(e, "step_up");
    const forgedProof = await phone.key.sign(nativeStepUpMessage(alice.userId, phone.deviceId, badNonce));
    const forgedStepUp = await api(e, "POST", "/auth/native/step-up", {
      token: phoneToken,
      body: { nonce: badNonce, proof: forgedProof }
    });
    expect(forgedStepUp.status).toBe(401);
    expect(forgedStepUp.body.error).toBe("invalid_proof");

    // Laptop signs revocation with root_sk to revoke the phone
    const phoneOrgToken = (await mintToken(e, phone, { orgId })).body.accessToken as string;
    const revokeNonce = await getChallenge(e, "revoke_device");
    const revokeProof = await alice.root.sign(nativeDeviceRevokeMessage(alice.userId, phone.deviceId, revokeNonce));
    const revoked = await api(e, "POST", `/auth/native/devices/${phone.deviceId}/revoke`, {
      token: laptopToken,
      body: { nonce: revokeNonce, proof: revokeProof }
    });
    expect(revoked.status).toBe(200);
    expect(revoked.body).toEqual({ ok: true, status: "revoked" });

    // Revoked phone can no longer mint tokens
    const phoneRetry = await mintToken(e, phone);
    expect(phoneRetry.status).toBe(403);
    expect(phoneRetry.body.error).toBe("device_revoked");

    // Even with its still-unexpired JWT, the revoked phone is rejected on WebSocket upgrade AND HTTP API routes
    const wsRes = await worker.fetch(
      new Request(`https://edge.cielon.test/org/${orgId}/ws?device=${phone.deviceId}`, {
        headers: {
          authorization: `Bearer ${phoneOrgToken}`,
          upgrade: "websocket"
        }
      }),
      e,
      ctx
    );
    expect(wsRes.status).toBe(401);
    expect((await wsRes.json()) as any).toMatchObject({ error: "device_revoked" });

    for (const [method, path, token, body] of [
      ["GET", `/org/${orgId}/shares`, phoneOrgToken, undefined],
      ["GET", `/org/${orgId}/policies`, phoneOrgToken, undefined],
      ["GET", "/auth/me", phoneToken, undefined],
      ["GET", "/auth/orgs", phoneToken, undefined],
      ["GET", "/auth/native/devices", phoneToken, undefined],
      ["GET", "/auth/native/bookmarks", phoneToken, undefined],
      ["POST", "/auth/native/pair/start", phoneToken, { initiatorEphemeralPub: b64urlEncode(crypto.getRandomValues(new Uint8Array(32))) }]
    ] as const) {
      const res = await api(e, method, path, { token, ...(body !== undefined ? { body } : {}) });
      expect(res.status, `${method} ${path}`).toBe(401);
      expect(res.body, `${method} ${path}`).toMatchObject({ error: "device_revoked" });
    }

    // Unrevoked laptop token continues to work across auth, native, and org HTTP routes.
    const laptopOrgToken = (await mintToken(e, laptop, { orgId })).body.accessToken as string;
    expect((await api(e, "GET", "/auth/me", { token: laptopToken })).status).toBe(200);
    expect((await api(e, "GET", "/auth/orgs", { token: laptopToken })).status).toBe(200);
    expect((await api(e, "GET", "/auth/native/devices", { token: laptopToken })).status).toBe(200);
    expect((await api(e, "GET", "/auth/native/bookmarks", { token: laptopToken })).status).toBe(200);
    expect((await api(e, "GET", `/org/${orgId}/shares`, { token: laptopOrgToken })).status).toBe(200);
  });

  it("enforces ALLOW_OPEN_TEAM_CREATION=false with SERVER_JOIN_SECRET on private self-hosted edges", async () => {
    const e = nativeEnv({
      ALLOW_OPEN_TEAM_CREATION: "false",
      SERVER_JOIN_SECRET: "super-secret-bootstrap"
    });
    const alice = await createIdentity();
    const mac = await alice.createDevice("dev_selfhost_1", "full");
    const token = (await mintToken(e, mac)).body.accessToken as string;

    const blocked = await api(e, "POST", "/auth/orgs", { token, body: { name: "Private Team" } });
    expect(blocked.status).toBe(403);
    expect(blocked.body.error).toBe("team_creation_restricted");

    const wrong = await api(e, "POST", "/auth/orgs", {
      token,
      headers: { "x-cielon-server-secret": "wrong" },
      body: { name: "Private Team" }
    });
    expect(wrong.status).toBe(403);

    const allowed = await api(e, "POST", "/auth/orgs", {
      token,
      headers: { "x-cielon-server-secret": "super-secret-bootstrap" },
      body: { name: "Private Team" }
    });
    expect(allowed.status).toBe(200);
    expect(allowed.body.organizationId).toMatch(/^org_/);
  });

  it("returns 501 (not 401) for WorkOS exchange/refresh when AUTH_MODE=native or WORKOS_CLIENT_ID is unset", async () => {
    const nativeWithResidualKey = nativeEnv({
      AUTH_MODE: "native",
      WORKOS_API_KEY: "sk_residual",
      WORKOS_CLIENT_ID: "client_test"
    });
    const hybridMissingClientId = nativeEnv({
      AUTH_MODE: "hybrid",
      WORKOS_API_KEY: "sk_residual",
      WORKOS_CLIENT_ID: undefined
    });

    for (const testEnv of [nativeWithResidualKey, hybridMissingClientId]) {
      const ex = await api(testEnv, "POST", "/auth/exchange", { body: { code: "code_123" } });
      expect(ex.status).toBe(501);
      const ref = await api(testEnv, "POST", "/auth/refresh", { body: { refreshToken: "rt_123" } });
      expect(ref.status).toBe(501);
    }
  });

  it("supports zero-knowledge E2EE device pairing rendezvous and encrypted team bookmarks sync", async () => {
    const e = nativeEnv();
    const alice = await createIdentity();
    const laptop = await alice.createDevice("dev_pair_laptop", "full", "MacBook Pro");
    const laptopToken = (await mintToken(e, laptop, { profile: { name: "Alice" } })).body.accessToken as string;

    const initEphPub = b64urlEncode(crypto.getRandomValues(new Uint8Array(32)));
    const reqEphPub = b64urlEncode(crypto.getRandomValues(new Uint8Array(32)));
    const reqDevPub = b64urlEncode(crypto.getRandomValues(new Uint8Array(32)));

    // 1. Primary device starts pairing session
    const started = await api(e, "POST", "/auth/native/pair/start", {
      token: laptopToken,
      body: { initiatorEphemeralPub: initEphPub }
    });
    expect(started.status).toBe(201);
    const { sessionId, shortCode, pairUrl } = started.body;
    expect(sessionId).toMatch(/^pair_/);
    expect(shortCode).toMatch(/^[A-Z2-9]{4}-[A-Z2-9]{4}$/);
    expect(pairUrl).toContain("cielon://pair?");

    // 2. New device looks up by short code (no auth required) and submits pairing request
    const lookedUp = await api(e, "POST", "/auth/native/pair/lookup", {
      body: { shortCode: shortCode.toLowerCase().replace("-", " ") }
    });
    expect(lookedUp.status).toBe(200);
    expect(lookedUp.body.sessionId).toBe(sessionId);
    expect(lookedUp.body.initiatorEphemeralPub).toBe(initEphPub);

    const requested = await api(e, "POST", `/auth/native/pair/${sessionId}/request`, {
      body: {
        requesterDeviceId: "dev_pair_phone",
        requesterPubKey: reqDevPub,
        requesterEphemeralPub: reqEphPub,
        requesterName: "Alice iPhone",
        requesterPlatform: "ios"
      }
    });
    expect(requested.status).toBe(200);
    expect(requested.body.status).toBe("requested");

    // Second requester cannot hijack the same pairing session
    const hijack = await api(e, "POST", `/auth/native/pair/${sessionId}/request`, {
      body: {
        requesterDeviceId: "dev_evil",
        requesterPubKey: b64urlEncode(crypto.getRandomValues(new Uint8Array(32))),
        requesterEphemeralPub: b64urlEncode(crypto.getRandomValues(new Uint8Array(32)))
      }
    });
    expect(hijack.status).toBe(409);

    // 3. Primary device polls status, sees requester keys, and uploads opaque E2EE ciphertext
    const status = await api(e, "GET", `/auth/native/pair/${sessionId}/status`, { token: laptopToken });
    expect(status.status).toBe(200);
    expect(status.body.status).toBe("requested");
    expect(status.body.requesterDeviceId).toBe("dev_pair_phone");
    expect(status.body.requesterEphemeralPub).toBe(reqEphPub);

    const approved = await api(e, "POST", `/auth/native/pair/${sessionId}/approve`, {
      token: laptopToken,
      body: { encryptedPayload: "nonce_b64.opaque_ciphertext_b64" }
    });
    expect(approved.status).toBe(200);

    // 4. New device consumes result once; ciphertext is purged on read
    const result = await api(
      e,
      "GET",
      `/auth/native/pair/${sessionId}/result?requesterPubKey=${encodeURIComponent(reqDevPub)}`
    );
    expect(result.status).toBe(200);
    expect(result.body.status).toBe("approved");
    expect(result.body.encryptedPayload).toBe("nonce_b64.opaque_ciphertext_b64");

    const secondRead = await api(
      e,
      "GET",
      `/auth/native/pair/${sessionId}/result?requesterPubKey=${encodeURIComponent(reqDevPub)}`
    );
    expect(secondRead.status).toBe(200);
    expect(secondRead.body.status).toBe("completed");
    expect(secondRead.body.encryptedPayload).toBeNull();

    // 5. Encrypted team bookmarks sync with optimistic version check
    const emptyBm = await api(e, "GET", "/auth/native/bookmarks", { token: laptopToken });
    expect(emptyBm.status).toBe(200);
    expect(emptyBm.body.bookmarks).toBeNull();

    const savedBm = await api(e, "PUT", "/auth/native/bookmarks", {
      token: laptopToken,
      body: { ciphertext: "enc_blob_v1", nonce: "nonce_v1", expectedVersion: 0 }
    });
    expect(savedBm.status).toBe(200);
    expect(savedBm.body.bookmarks.version).toBe(1);

    // Stale version fails with 409 version_conflict
    const conflict = await api(e, "PUT", "/auth/native/bookmarks", {
      token: laptopToken,
      body: { ciphertext: "enc_blob_stale", nonce: "nonce_stale", expectedVersion: 0 }
    });
    expect(conflict.status).toBe(409);
    expect(conflict.body.currentVersion).toBe(1);

    const updatedBm = await api(e, "PUT", "/auth/native/bookmarks", {
      token: laptopToken,
      body: { ciphertext: "enc_blob_v2", nonce: "nonce_v2", expectedVersion: 1 }
    });
    expect(updatedBm.status).toBe(200);
    expect(updatedBm.body.bookmarks.version).toBe(2);
  });
});
