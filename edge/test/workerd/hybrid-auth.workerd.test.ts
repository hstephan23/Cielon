import { env, introspectWorkflow, runInDurableObject } from "cloudflare:test";
import { exportJWK, generateKeyPair, SignJWT } from "jose";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { handleAuthRoute } from "../../src/auth-routes";
import { b64urlEncode } from "../../src/cloud/crypto";
import type { Env } from "../../src/env";
import {
  deriveNativeUserId,
  deviceCertMessage,
  nativeStepUpMessage,
  nativeTokenMessage,
  type DeviceDelegationCert,
  type NativeDeviceTier
} from "../../src/native-auth";

const WORKOS_CLIENT_ID = "client_hybrid_test";
const WORKOS_ISSUER = `https://api.workos.com/user_management/${WORKOS_CLIENT_ID}`;
const WORKOS_JWKS_URL = "https://jwks.hybrid.test/jwks";
const WORKOS_KID = "hybrid-test-kid";

const directory = () => env.USER_DIRECTORY!.get(env.USER_DIRECTORY!.idFromName("users1"));
const orgRoom = (orgId: string) => env.ORG_ROOMS!.get(env.ORG_ROOMS!.idFromName(`org1/${orgId}`));
const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 14)}`;

const hybridEnv = (): Env =>
  ({
    ...(env as unknown as Env),
    AUTH_MODE: "hybrid",
    WORKOS_API_KEY: "sk_test",
    WORKOS_CLIENT_ID,
    WORKOS_ISSUER,
    WORKOS_JWKS_URL,
    ORG_MULTIPLAYER_ACCESS: "everyone",
    ORG_DRIVING_ACCESS: "everyone"
  }) as Env;

let workosPrivateKey: CryptoKey;
let fetchSpy: ReturnType<typeof vi.spyOn>;

beforeAll(async () => {
  const { privateKey, publicKey } = await generateKeyPair("ES256", { extractable: true });
  workosPrivateKey = privateKey;
  const jwk = { ...(await exportJWK(publicKey)), kid: WORKOS_KID, use: "sig", alg: "ES256" };
  const originalFetch = globalThis.fetch.bind(globalThis);
  fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation((input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    if (url === WORKOS_JWKS_URL) {
      return Promise.resolve(
        new Response(JSON.stringify({ keys: [jwk] }), {
          status: 200,
          headers: { "content-type": "application/json" }
        })
      );
    }
    return originalFetch(input, init);
  });
});

afterAll(() => {
  fetchSpy?.mockRestore();
});

const mintWorkOsJwt = async (userId: string, orgId?: string): Promise<string> =>
  new SignJWT({ ...(orgId ? { org_id: orgId } : {}), sid: `sess_${userId}` })
    .setProtectedHeader({ alg: "ES256", kid: WORKOS_KID })
    .setIssuer(WORKOS_ISSUER)
    .setSubject(userId)
    .setIssuedAt()
    .setExpirationTime("1h")
    .sign(workosPrivateKey);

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

interface NativeTestUser {
  userId: string;
  deviceId: string;
  root: KeyHandle;
  key: KeyHandle;
  cert: DeviceDelegationCert;
  certSig: string;
  token: string;
}

const callAuth = async (method: string, path: string, bearer?: string, body?: unknown) => {
  const url = new URL(`https://edge.test${path}`);
  const res = (await handleAuthRoute(
    new Request(url, {
      method,
      headers: {
        ...(bearer ? { authorization: `Bearer ${bearer}` } : {}),
        ...(body !== undefined ? { "content-type": "application/json" } : {})
      },
      ...(body !== undefined ? { body: JSON.stringify(body) } : {})
    }),
    hybridEnv(),
    url
  ))!;
  return { status: res.status, body: (await res.json()) as Record<string, unknown> };
};

const createNativeUser = async (name: string, tier: NativeDeviceTier = "full"): Promise<NativeTestUser> => {
  const root = await genEd25519();
  const userId = (await deriveNativeUserId(root.pub))!;
  const deviceId = `dev_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;
  const key = await genEd25519();
  const cert: DeviceDelegationCert = {
    v: 1,
    userId,
    rootPubKey: root.pub,
    deviceId,
    devicePubKey: key.pub,
    issuedAt: Date.now(),
    tier,
    deviceName: `${name} Mac`,
    platform: "macos"
  };
  const certSig = await root.sign(deviceCertMessage(cert));
  const ch = await callAuth("POST", "/auth/native/challenge", undefined, { purpose: "token" });
  expect(ch.status).toBe(200);
  const nonce = ch.body.nonce as string;
  const proof = await key.sign(nativeTokenMessage(userId, deviceId, "", nonce));
  const tok = await callAuth("POST", "/auth/native/token", undefined, {
    cert,
    certSig,
    nonce,
    proof,
    profile: { name }
  });
  expect(tok.status).toBe(200);
  return { userId, deviceId, root, key, cert, certSig, token: tok.body.accessToken as string };
};

const mintNativeStepUp = async (user: NativeTestUser): Promise<string> => {
  const ch = await callAuth("POST", "/auth/native/challenge", undefined, { purpose: "step_up" });
  expect(ch.status).toBe(200);
  const nonce = ch.body.nonce as string;
  const proof = await user.root.sign(nativeStepUpMessage(user.userId, user.deviceId, nonce));
  const res = await callAuth("POST", "/auth/native/step-up", user.token, { nonce, proof });
  expect(res.status).toBe(200);
  return (res.body.stepUp as { token: string }).token;
};

const mintWorkOsStepUp = async (userId: string): Promise<string> => {
  const res = await callAuth("POST", "/auth/exchange", undefined, { code: `code:${userId}` });
  expect(res.status).toBe(200);
  return (res.body.stepUp as { token: string }).token;
};

const workosControl = (path: "__users" | "__memberships" | "__orgs" | "__fail", body: unknown) =>
  fetch(`https://api.workos.com/${path}`, { method: "POST", body: JSON.stringify(body) }).then(
    (r) => r.json() as Promise<Record<string, string>>
  );

interface WorkOsState {
  orgs: { id: string; name: string }[];
  users: { id: string; email: string }[];
  memberships: { id: string; user_id: string; organization_id: string; role: string }[];
  deletedOrgs: string[];
}

const workosState = async (): Promise<WorkOsState> => (await fetch("https://api.workos.com/__state")).json();

const seedWorkOsUser = async (
  orgId: string,
  role: "admin" | "member",
  opts: { orgName?: string; syncToDirectory?: boolean; directoryMembershipId?: string } = {}
) => {
  const userId = newId("user");
  const email = `${newId("w")}@example.net`;
  const user = await workosControl("__users", { id: userId, email, first_name: "WorkOS", last_name: "User" });
  const membership = await workosControl("__memberships", {
    user_id: userId,
    organization_id: orgId,
    role,
    email,
    ...(opts.orgName ? { organization_name: opts.orgName } : {})
  });
  const workosMembershipId = membership.id!;
  let directoryMembershipId: string | undefined;
  if (opts.syncToDirectory) {
    const now = new Date().toISOString();
    await directory().upsert({
      id: userId,
      email,
      first_name: "WorkOS",
      last_name: "User",
      profile_picture_url: null,
      created_at: user.created_at ?? now,
      updated_at: user.updated_at ?? now
    });
    directoryMembershipId = opts.directoryMembershipId ?? workosMembershipId;
    await directory().upsertMembership({
      id: directoryMembershipId,
      organization_id: orgId,
      user_id: userId,
      role,
      status: "active",
      created_at: now,
      updated_at: now
    });
  }
  const token = await mintWorkOsJwt(userId, orgId);
  return { userId, email, workosMembershipId, directoryMembershipId, token };
};

const seedOrgInBoth = async (name: string) => {
  const orgId = newId("org");
  const now = new Date().toISOString();
  await workosControl("__orgs", { id: orgId, name });
  await directory().upsertOrganization({
    id: orgId,
    name,
    external_id: null,
    domains: [],
    created_at: now,
    updated_at: now
  });
  return orgId;
};

const addNativeMemberToOrg = async (orgId: string, userId: string, role: "admin" | "member"): Promise<string> => {
  const membershipId = newId("om_nat");
  const now = new Date().toISOString();
  await directory().upsertMembership({
    id: membershipId,
    organization_id: orgId,
    user_id: userId,
    role,
    status: "active",
    created_at: now,
    updated_at: now
  });
  return membershipId;
};

describe("AUTH_MODE=hybrid split-brain org authorization, mirroring, and deletion safety", () => {
  it("blocks a WorkOS admin removed by a native admin (even with distinct UD vs WorkOS membership IDs) and mirrors removal to WorkOS", async () => {
    const orgName = "Hybrid Removal Corp";
    const orgId = await seedOrgInBoth(orgName);
    const nativeAdmin = await createNativeUser("Native Admin");
    await addNativeMemberToOrg(orgId, nativeAdmin.userId, "admin");

    // Deliberately use a distinct UserDirectory membership ID vs WorkOS membership ID
    const udMembershipId = newId("om_ud");
    const workosAdmin = await seedWorkOsUser(orgId, "admin", {
      orgName,
      syncToDirectory: true,
      directoryMembershipId: udMembershipId
    });
    const bystander = await seedWorkOsUser(orgId, "member", { orgName, syncToDirectory: true });
    const stepUp = await mintWorkOsStepUp(workosAdmin.userId);

    // Native admin removes the WorkOS admin using the UserDirectory membership ID.
    const removed = await callAuth("DELETE", `/auth/orgs/${orgId}/members/${udMembershipId}`, nativeAdmin.token);
    expect(removed).toEqual({ status: 200, body: { ok: true } });

    // Mirror to WorkOS + UserDirectory tombstone + OrgRoom revocation all took effect.
    expect((await workosState()).memberships.some((m) => m.id === workosAdmin.workosMembershipId)).toBe(false);
    expect(await directory().orgMembershipStatus(orgId, workosAdmin.userId)).toMatchObject({
      memberDeleted: true
    });
    expect(await orgRoom(orgId).isUserRevoked(workosAdmin.userId)).toBe(true);

    // Removed WorkOS admin is rejected with 403 on DELETE org, PATCH org, and member/invite routes.
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}`, workosAdmin.token, { confirm: orgName, stepUp })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, workosAdmin.token, { name: "Hijacked" })).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect(await callAuth("GET", `/auth/orgs/${orgId}/members`, workosAdmin.token)).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect(
      await callAuth("PATCH", `/auth/orgs/${orgId}/members/${bystander.workosMembershipId}`, workosAdmin.token, {
        role: "admin"
      })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}/members/${bystander.workosMembershipId}`, workosAdmin.token)
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(
      await callAuth("POST", `/auth/orgs/${orgId}/invitations`, workosAdmin.token, { emails: ["x@example.net"] })
    ).toEqual({ status: 403, body: { error: "forbidden" } });

    // Org remains intact for the native admin.
    expect(await directory().getNativeOrg(orgId)).toMatchObject({ id: orgId, name: orgName });
    expect((await workosState()).deletedOrgs).not.toContain(orgId);
  });

  it("still enforces 403 in gate() and deleteOrgRoute() when WorkOS still thinks a removed WorkOS admin is active (split-brain defense-in-depth)", async () => {
    const orgName = "Split Brain Removal Corp";
    const orgId = await seedOrgInBoth(orgName);
    const nativeAdmin = await createNativeUser("Native Admin");
    await addNativeMemberToOrg(orgId, nativeAdmin.userId, "admin");
    const workosAdmin = await seedWorkOsUser(orgId, "admin", { orgName, syncToDirectory: true });
    const bystander = await seedWorkOsUser(orgId, "member", { orgName, syncToDirectory: true });
    const stepUp = await mintWorkOsStepUp(workosAdmin.userId);

    // Inject a transient WorkOS failure on DELETE so WorkOS retains the stale admin membership.
    await workosControl("__fail", {
      path: `/user_management/organization_memberships/${workosAdmin.workosMembershipId}`,
      method: "DELETE",
      times: 1,
      status: 500
    });

    const removed = await callAuth(
      "DELETE",
      `/auth/orgs/${orgId}/members/${workosAdmin.directoryMembershipId}`,
      nativeAdmin.token
    );
    expect(removed).toEqual({ status: 200, body: { ok: true } });

    // Confirm real split-brain: WorkOS still has the admin membership active!
    expect(
      (await workosState()).memberships.some((m) => m.id === workosAdmin.workosMembershipId && m.role === "admin")
    ).toBe(true);

    // Despite stale WorkOS state, gate() and deleteOrgRoute() enforce UserDirectory/OrgRoom revocation -> 403.
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}`, workosAdmin.token, { confirm: orgName, stepUp })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, workosAdmin.token, { name: "Stale Rename" })).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect(await callAuth("GET", `/auth/orgs/${orgId}/members`, workosAdmin.token)).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}/members/${bystander.workosMembershipId}`, workosAdmin.token)
    ).toEqual({ status: 403, body: { error: "forbidden" } });

    // Also verify OrgRoom-only revocation (when WorkOS user has no row at all in UserDirectory).
    const unsyncedAdmin = await seedWorkOsUser(orgId, "admin", { orgName, syncToDirectory: false });
    const unsyncedStepUp = await mintWorkOsStepUp(unsyncedAdmin.userId);
    await orgRoom(orgId).onMemberRevoked(unsyncedAdmin.userId);

    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}`, unsyncedAdmin.token, { confirm: orgName, stepUp: unsyncedStepUp })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, unsyncedAdmin.token, { name: "Blocked" })).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect(await callAuth("GET", `/auth/orgs/${orgId}/members`, unsyncedAdmin.token)).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
  });

  it("blocks a WorkOS admin demoted to member by a native admin (both mirrored and split-brain) while keeping member read access", async () => {
    const orgName = "Hybrid Demotion Corp";
    const orgId = await seedOrgInBoth(orgName);
    const nativeAdmin = await createNativeUser("Native Admin");
    await addNativeMemberToOrg(orgId, nativeAdmin.userId, "admin");

    const udMembershipId = newId("om_ud");
    const workosAdmin = await seedWorkOsUser(orgId, "admin", {
      orgName,
      syncToDirectory: true,
      directoryMembershipId: udMembershipId
    });
    const bystander = await seedWorkOsUser(orgId, "member", { orgName, syncToDirectory: true });
    const stepUp = await mintWorkOsStepUp(workosAdmin.userId);

    // 1. Normal hybrid demotion: native admin demotes WorkOS admin -> mirrors to WorkOS.
    const demoted = await callAuth("PATCH", `/auth/orgs/${orgId}/members/${udMembershipId}`, nativeAdmin.token, {
      role: "member"
    });
    expect(demoted).toEqual({ status: 200, body: { ok: true } });
    expect((await workosState()).memberships.find((m) => m.id === workosAdmin.workosMembershipId)?.role).toBe("member");
    expect(await directory().orgMembershipStatus(orgId, workosAdmin.userId)).toMatchObject({
      memberRole: "member",
      memberStatus: "active",
      memberDeleted: false
    });

    // Demoted user gets 403 on all admin routes, but still 200 on GET /members.
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}`, workosAdmin.token, { confirm: orgName, stepUp })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, workosAdmin.token, { name: "Nope" })).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect(
      await callAuth("PATCH", `/auth/orgs/${orgId}/members/${bystander.workosMembershipId}`, workosAdmin.token, {
        role: "admin"
      })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}/members/${bystander.workosMembershipId}`, workosAdmin.token)
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(await callAuth("GET", `/auth/orgs/${orgId}/invitations`, workosAdmin.token)).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect((await callAuth("GET", `/auth/orgs/${orgId}/members`, workosAdmin.token)).status).toBe(200);

    // 2. Split-brain demotion: WorkOS PUT fails so WorkOS still reports admin, UserDirectory reports member.
    const secondAdmin = await seedWorkOsUser(orgId, "admin", { orgName, syncToDirectory: true });
    const secondStepUp = await mintWorkOsStepUp(secondAdmin.userId);
    await workosControl("__fail", {
      path: `/user_management/organization_memberships/${secondAdmin.workosMembershipId}`,
      method: "PUT",
      times: 1,
      status: 500
    });

    const splitDemote = await callAuth(
      "PATCH",
      `/auth/orgs/${orgId}/members/${secondAdmin.directoryMembershipId}`,
      nativeAdmin.token,
      { role: "member" }
    );
    expect(splitDemote).toEqual({ status: 200, body: { ok: true } });
    // WorkOS still thinks secondAdmin is admin!
    expect((await workosState()).memberships.find((m) => m.id === secondAdmin.workosMembershipId)?.role).toBe("admin");

    // Admin routes are STILL denied with 403, while GET /members stays 200.
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}`, secondAdmin.token, { confirm: orgName, stepUp: secondStepUp })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, secondAdmin.token, { name: "Blocked" })).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
    expect(
      await callAuth("POST", `/auth/orgs/${orgId}/invitations`, secondAdmin.token, { emails: ["z@example.net"] })
    ).toEqual({ status: 403, body: { error: "forbidden" } });
    expect((await callAuth("GET", `/auth/orgs/${orgId}/members`, secondAdmin.token)).status).toBe(200);

    // Effective-role union: nativeAdmin cannot leave now because secondAdmin was demoted in UserDirectory
    // (even though WorkOS still stale-reports secondAdmin as admin).
    expect(await callAuth("POST", `/auth/orgs/${orgId}/leave`, nativeAdmin.token)).toEqual({
      status: 409,
      body: { error: "last_admin" }
    });
  });

  it("mirrors WorkOS admin demotions and removals to UserDirectory and OrgRoom (for both WorkOS and native members)", async () => {
    const orgName = "WorkOS Mirror Corp";
    const orgId = await seedOrgInBoth(orgName);
    const workosAdmin = await seedWorkOsUser(orgId, "admin", { orgName, syncToDirectory: true });
    const otherWorkosAdmin = await seedWorkOsUser(orgId, "admin", {
      orgName,
      syncToDirectory: true,
      directoryMembershipId: newId("om_ud")
    });
    const nativeAdmin = await createNativeUser("Native Peer");
    const nativeMembershipId = await addNativeMemberToOrg(orgId, nativeAdmin.userId, "admin");

    // WorkOS admin demotes another WorkOS admin -> UserDirectory row (even with distinct ID) is updated to member.
    expect(
      await callAuth("PATCH", `/auth/orgs/${orgId}/members/${otherWorkosAdmin.workosMembershipId}`, workosAdmin.token, {
        role: "member"
      })
    ).toEqual({ status: 200, body: { ok: true } });
    expect(await directory().orgMembershipStatus(orgId, otherWorkosAdmin.userId)).toMatchObject({
      memberRole: "member",
      memberStatus: "active",
      memberDeleted: false
    });

    // Re-promoting back to admin mirrors to UserDirectory too, restoring admin access cleanly.
    expect(
      await callAuth("PATCH", `/auth/orgs/${orgId}/members/${otherWorkosAdmin.workosMembershipId}`, workosAdmin.token, {
        role: "admin"
      })
    ).toEqual({ status: 200, body: { ok: true } });
    expect(await directory().orgMembershipStatus(orgId, otherWorkosAdmin.userId)).toMatchObject({
      memberRole: "admin",
      memberStatus: "active",
      memberDeleted: false
    });
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, otherWorkosAdmin.token, { name: "Restored Admin" })).toEqual({
      status: 200,
      body: { organizationId: orgId, name: "Restored Admin" }
    });

    // WorkOS admin removes the WorkOS member -> UserDirectory row is tombstoned & OrgRoom revoked.
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}/members/${otherWorkosAdmin.workosMembershipId}`, workosAdmin.token)
    ).toEqual({ status: 200, body: { ok: true } });
    expect(await directory().orgMembershipStatus(orgId, otherWorkosAdmin.userId)).toMatchObject({
      memberDeleted: true
    });
    expect(await orgRoom(orgId).isUserRevoked(otherWorkosAdmin.userId)).toBe(true);

    // WorkOS admin demotes native admin -> UserDirectory updated; native user loses admin rights.
    expect(
      await callAuth("PATCH", `/auth/orgs/${orgId}/members/${nativeMembershipId}`, workosAdmin.token, {
        role: "member"
      })
    ).toEqual({ status: 200, body: { ok: true } });
    expect(await directory().orgMembershipStatus(orgId, nativeAdmin.userId)).toMatchObject({
      memberRole: "member",
      memberStatus: "active"
    });
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, nativeAdmin.token, { name: "Denied" })).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });

    // WorkOS admin removes native member -> UserDirectory tombstoned & OrgRoom revoked.
    expect(
      await callAuth("DELETE", `/auth/orgs/${orgId}/members/${nativeMembershipId}`, workosAdmin.token)
    ).toEqual({ status: 200, body: { ok: true } });
    expect(await directory().orgMembershipStatus(orgId, nativeAdmin.userId)).toMatchObject({
      memberDeleted: true
    });
    expect(await orgRoom(orgId).isUserRevoked(nativeAdmin.userId)).toBe(true);
    expect(await callAuth("GET", `/auth/orgs/${orgId}/members`, nativeAdmin.token)).toEqual({
      status: 403,
      body: { error: "forbidden" }
    });
  });

  it("prevents last WorkOS user DELETE /auth/me from deleting/purging an org while active native members remain", async () => {
    const orgName = "Native Survivors Org";
    const orgId = await seedOrgInBoth(orgName);

    // Only WorkOS member is workosAdmin (admin); nativeMember is a non-admin native member in UserDirectory.
    const workosAdmin = await seedWorkOsUser(orgId, "admin", { orgName, syncToDirectory: false });
    const nativeMember = await createNativeUser("Native Survivor");
    const nativeMembershipId = await addNativeMemberToOrg(orgId, nativeMember.userId, "member");
    const stepUp = await mintWorkOsStepUp(workosAdmin.userId);

    // 1. Sole remaining admin across both directories -> 409 last_admin; org and user must NOT be deleted.
    const blocked = await callAuth("DELETE", "/auth/me", workosAdmin.token, {
      confirm: workosAdmin.email,
      stepUp
    });
    expect(blocked).toEqual({ status: 409, body: { error: "last_admin", organization: orgName } });
    expect((await workosState()).users.some((u) => u.id === workosAdmin.userId)).toBe(true);
    expect((await workosState()).deletedOrgs).not.toContain(orgId);
    expect(await directory().getNativeOrg(orgId)).toMatchObject({ id: orgId, name: orgName });
    expect((await orgRoom(orgId).getOrgCloudAndVaultState(nativeMember.userId)).purged).toBe(false);

    // 2. Promote the native member to admin, then retry DELETE /auth/me as the last WorkOS user:
    //    Account deletes cleanly (200), AND the org is NOT deleted/purged!
    expect(await directory().setNativeMembershipRole(nativeMembershipId, "admin")).toBe(true);
    const deleted = await callAuth("DELETE", "/auth/me", workosAdmin.token, {
      confirm: workosAdmin.email,
      stepUp
    });
    expect(deleted).toEqual({ status: 200, body: { ok: true } });

    expect((await workosState()).users.some((u) => u.id === workosAdmin.userId)).toBe(false);
    expect((await workosState()).deletedOrgs).not.toContain(orgId);
    expect(await directory().getNativeOrg(orgId)).toMatchObject({ id: orgId, name: orgName });
    expect(await orgRoom(orgId).getOrgCloudAndVaultState(nativeMember.userId)).toMatchObject({
      purged: false,
      revoked: false
    });
    expect(await orgRoom(orgId).isUserRevoked(workosAdmin.userId)).toBe(true);

    // Native admin still owns and can administer the surviving org.
    expect(await callAuth("PATCH", `/auth/orgs/${orgId}`, nativeMember.token, { name: "Still Alive" })).toEqual({
      status: 200,
      body: { organizationId: orgId, name: "Still Alive" }
    });

    // 3. Last WorkOS *member* (non-admin) calls DELETE /auth/me while a native member remains ->
    //    account deletes (200) and org is NOT deleted/purged.
    const memberOnlyOrgName = "WorkOS Member Leaves Native";
    const memberOnlyOrgId = await seedOrgInBoth(memberOnlyOrgName);
    const workosMember = await seedWorkOsUser(memberOnlyOrgId, "member", {
      orgName: memberOnlyOrgName,
      syncToDirectory: false
    });
    const survivingNative = await createNativeUser("Native Member Survivor");
    await addNativeMemberToOrg(memberOnlyOrgId, survivingNative.userId, "admin");
    const memberStepUp = await mintWorkOsStepUp(workosMember.userId);
    expect(
      await callAuth("DELETE", "/auth/me", workosMember.token, {
        confirm: workosMember.email,
        stepUp: memberStepUp
      })
    ).toEqual({ status: 200, body: { ok: true } });
    expect((await workosState()).deletedOrgs).not.toContain(memberOnlyOrgId);
    expect(await directory().getNativeOrg(memberOnlyOrgId)).toMatchObject({
      id: memberOnlyOrgId,
      name: memberOnlyOrgName
    });
  });

  it("prevents last native user DELETE /auth/me from deleting an org while active WorkOS members remain", async () => {
    const orgName = "WorkOS Survivors Org";
    const orgId = await seedOrgInBoth(orgName);

    const nativeAdmin = await createNativeUser("Last Native Admin");
    await addNativeMemberToOrg(orgId, nativeAdmin.userId, "admin");
    // WorkOS member exists only in WorkOS (not synced to UserDirectory).
    const workosMember = await seedWorkOsUser(orgId, "member", { orgName, syncToDirectory: false });
    const nativeStepUp = await mintNativeStepUp(nativeAdmin);

    // Sole admin across both directories -> 409 last_admin, org preserved.
    const blocked = await callAuth("DELETE", "/auth/me", nativeAdmin.token, {
      confirm: nativeAdmin.userId,
      stepUp: nativeStepUp
    });
    expect(blocked).toEqual({ status: 409, body: { error: "last_admin", organization: orgName } });
    expect(await directory().getNativeOrg(orgId)).toMatchObject({ id: orgId, name: orgName });
    expect((await workosState()).deletedOrgs).not.toContain(orgId);

    // Add a WorkOS admin -> native admin can delete their account, and org survives for WorkOS members.
    const workosAdmin = await seedWorkOsUser(orgId, "admin", { orgName, syncToDirectory: false });
    const ok = await callAuth("DELETE", "/auth/me", nativeAdmin.token, {
      confirm: nativeAdmin.userId,
      stepUp: nativeStepUp
    });
    expect(ok).toEqual({ status: 200, body: { ok: true } });
    expect(await directory().getNativeOrg(orgId)).toMatchObject({ id: orgId, name: orgName });
    expect((await workosState()).deletedOrgs).not.toContain(orgId);
    expect((await orgRoom(orgId).getOrgCloudAndVaultState(workosMember.userId)).purged).toBe(false);
    expect((await callAuth("GET", `/auth/orgs/${orgId}/members`, workosAdmin.token)).status).toBe(200);
  });

  it("unions WorkOS and UserDirectory members in leaveOrg and in deleteOrgRoute ORG_PURGE memberUserIds", async () => {
    const orgName = "Union Leave And Purge";
    const orgId = await seedOrgInBoth(orgName);

    const workosAdmin = await seedWorkOsUser(orgId, "admin", { orgName, syncToDirectory: false });
    const nativeMember = await createNativeUser("Native Leave Check");
    const nativeMembershipId = await addNativeMemberToOrg(orgId, nativeMember.userId, "member");

    // WorkOS admin cannot leave while native member remains -> 409 last_admin (not sole_member).
    expect(await callAuth("POST", `/auth/orgs/${orgId}/leave`, workosAdmin.token)).toEqual({
      status: 409,
      body: { error: "last_admin" }
    });

    // Once native member is promoted to admin, WorkOS admin can leave cleanly.
    expect(await directory().setNativeMembershipRole(nativeMembershipId, "admin")).toBe(true);
    expect(await callAuth("POST", `/auth/orgs/${orgId}/leave`, workosAdmin.token)).toEqual({
      status: 200,
      body: { ok: true }
    });

    // Now test deleteOrgRoute ORG_PURGE memberUserIds includes BOTH unsynced WorkOS members and native-only members.
    const purgeOrgName = "Hybrid Full Purge";
    const purgeOrgId = await seedOrgInBoth(purgeOrgName);
    const deleterAdmin = await seedWorkOsUser(purgeOrgId, "admin", { orgName: purgeOrgName, syncToDirectory: true });
    const workosOnlyMember = await seedWorkOsUser(purgeOrgId, "member", {
      orgName: purgeOrgName,
      syncToDirectory: false
    });
    const nativeOnlyMember = await createNativeUser("Native Purge Target");
    await addNativeMemberToOrg(purgeOrgId, nativeOnlyMember.userId, "member");

    // Seed RegistryRooms for both the WorkOS-only member and the native-only member.
    for (const uid of [workosOnlyMember.userId, nativeOnlyMember.userId]) {
      await runInDurableObject(
        env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${purgeOrgId}/${uid}`)),
        (_i, state) => {
          state.storage.sql.exec(
            "INSERT INTO rows (kind, id, seq, deleted, del_hlc, fields, clocks) VALUES ('chats', ?, 1, 0, NULL, '{}', '{}')",
            newId("chat")
          );
        }
      );
    }

    const deleteStepUp = await mintWorkOsStepUp(deleterAdmin.userId);
    await using orgPurges = await introspectWorkflow(env.ORG_PURGE);
    const del = await callAuth("DELETE", `/auth/orgs/${purgeOrgId}`, deleterAdmin.token, {
      confirm: purgeOrgName,
      stepUp: deleteStepUp
    });
    expect(del).toEqual({ status: 200, body: { ok: true } });

    const [workflow] = await orgPurges.get();
    await workflow!.waitForStatus("complete");

    const tableNames = (stub: DurableObjectStub) =>
      runInDurableObject(stub, (_i, state) =>
        state.storage.sql
          .exec<{ name: string }>(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '\\_%' ESCAPE '\\' AND name NOT LIKE 'sqlite_%'"
          )
          .toArray()
          .map((r) => r.name)
      );

    expect(
      await tableNames(env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${purgeOrgId}/${workosOnlyMember.userId}`)))
    ).toEqual(["purge_marker"]);
    expect(
      await tableNames(env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${purgeOrgId}/${nativeOnlyMember.userId}`)))
    ).toEqual(["purge_marker"]);
  });

  it("includes unsynced WorkOS members in ORG_PURGE and mirrors deletion to WorkOS when a native admin deletes a hybrid org", async () => {
    const tableNames = (stub: DurableObjectStub) =>
      runInDurableObject(stub, (_i, state) =>
        state.storage.sql
          .exec<{ name: string }>(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '\\_%' ESCAPE '\\' AND name NOT LIKE 'sqlite_%'"
          )
          .toArray()
          .map((r) => r.name)
      );

    const nativeDelName = "Native Deletes Hybrid";
    const nativeDelOrgId = await seedOrgInBoth(nativeDelName);
    const nativeDeleter = await createNativeUser("Native Deleter");
    await addNativeMemberToOrg(nativeDelOrgId, nativeDeleter.userId, "admin");
    const unsyncedWorkos = await seedWorkOsUser(nativeDelOrgId, "member", {
      orgName: nativeDelName,
      syncToDirectory: false
    });
    await runInDurableObject(
      env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${nativeDelOrgId}/${unsyncedWorkos.userId}`)),
      (_i, state) => {
        state.storage.sql.exec(
          "INSERT INTO rows (kind, id, seq, deleted, del_hlc, fields, clocks) VALUES ('chats', ?, 1, 0, NULL, '{}', '{}')",
          newId("chat")
        );
      }
    );
    const nativeDelStepUp = await mintNativeStepUp(nativeDeleter);
    await using nativeOrgPurges = await introspectWorkflow(env.ORG_PURGE);
    expect(
      await callAuth("DELETE", `/auth/orgs/${nativeDelOrgId}`, nativeDeleter.token, {
        confirm: nativeDelName,
        stepUp: nativeDelStepUp
      })
    ).toEqual({ status: 200, body: { ok: true } });
    const [nativeWorkflow] = await nativeOrgPurges.get();
    await nativeWorkflow!.waitForStatus("complete");
    expect((await workosState()).deletedOrgs).toContain(nativeDelOrgId);
    expect(
      await tableNames(env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${nativeDelOrgId}/${unsyncedWorkos.userId}`)))
    ).toEqual(["purge_marker"]);
  });
});
