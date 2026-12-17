import type { Verified } from "./auth";
import type { Env } from "./env";
import { callDurableObjectRpc } from "./forward";
import { json } from "./http";
import { DEFAULT_ORG_POLICIES, orgRoomName, type OrgPolicies } from "./org-policies";
import type { OrgRoom } from "./org-room";
import type { OrgMembershipStatus, UserDirectory } from "./user-directory";
import { listOrgs, WorkOsAuthFailed } from "./workos";

const USER_DIRECTORY_NAME = "users1";

const orgGone = (): Response =>
  json({ error: "gone", message: "This organization was deleted." }, 410);

export const callOrgRoom = <R>(
  env: Pick<Env, "ORG_ROOMS">,
  orgId: string,
  call: (room: DurableObjectStub<OrgRoom>) => R,
  options: { readonly safeToRetry: boolean }
): Promise<Awaited<R>> =>
  callDurableObjectRpc(
    () => {
      if (!env.ORG_ROOMS) throw new Error("ORG_ROOMS binding unavailable");
      return env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    },
    call,
    options
  );

export const callUserDirectory = <R>(
  env: Pick<Env, "USER_DIRECTORY">,
  call: (directory: DurableObjectStub<UserDirectory>) => R,
  options: { readonly safeToRetry: boolean }
): Promise<Awaited<R>> =>
  callDurableObjectRpc(
    () => {
      if (!env.USER_DIRECTORY) throw new Error("USER_DIRECTORY binding unavailable");
      return env.USER_DIRECTORY.get(env.USER_DIRECTORY.idFromName(USER_DIRECTORY_NAME));
    },
    call,
    options
  );

export type OrgAccessResult =
  | { readonly denied: Response; readonly isAdmin?: undefined }
  | { readonly denied?: undefined; readonly isAdmin: boolean };

/** Check org access via `UserDirectory` and/or WorkOS, keeping dev/test mode
 * without seeded rows working for reads while always verifying admin on writes
 * and respecting `OrgRoom` revocations and deletions. */
export const verifyOrgAccess = async (
  env: Pick<Env, "USER_DIRECTORY" | "WORKOS_API_KEY"> & Partial<Pick<Env, "AUTH_MODE">>,
  auth: Verified,
  orgId: string,
  requireAdmin: boolean,
  allowRunner = false
): Promise<OrgAccessResult> => {
  if (auth.kind === "runner" && !allowRunner) return { denied: json({ error: "forbidden" }, 403) };

  let status: OrgMembershipStatus | undefined;
  if (env.USER_DIRECTORY) {
    status = await callUserDirectory(env, (d) => d.orgMembershipStatus(orgId, auth.userId), {
      safeToRetry: true
    });
    if (status.orgDeleted) return { denied: orgGone() };
  }

  const nativeCaller =
    env.AUTH_MODE === "native" ||
    auth.authMethod === "native" ||
    auth.userId.startsWith("cid_");
  const apiKey = nativeCaller ? undefined : env.WORKOS_API_KEY;
  if (apiKey) {
    let memberships: Awaited<ReturnType<typeof listOrgs>>;
    try {
      memberships = await listOrgs(apiKey, auth.userId);
    } catch (e) {
      if (e instanceof WorkOsAuthFailed) {
        return { denied: json({ error: e.message }, e.status === 401 ? 401 : 502) };
      }
      return { denied: json({ error: "upstream" }, 502) };
    }
    const found = memberships.find((m) => m.organizationId === orgId);
    if (!found) return { denied: json({ error: "forbidden" }, 403) };
    if (requireAdmin && found.role !== "admin") return { denied: json({ error: "forbidden" }, 403) };
    return { isAdmin: found.role === "admin" };
  }

  if (nativeCaller) {
    if (!status || status.memberDeleted || status.memberStatus !== "active") {
      return { denied: json({ error: "forbidden" }, 403) };
    }
    if (requireAdmin && status.memberRole !== "admin") {
      return { denied: json({ error: "forbidden" }, 403) };
    }
    return { isAdmin: status.memberRole === "admin" };
  }

  if (status?.anyMembersRecorded) {
    if (status.memberDeleted || status.memberStatus !== "active") {
      return { denied: json({ error: "forbidden" }, 403) };
    }
    if (requireAdmin && status.memberRole !== "admin") {
      return { denied: json({ error: "forbidden" }, 403) };
    }
    return { isAdmin: status.memberRole === "admin" };
  }

  if (requireAdmin) return { denied: json({ error: "forbidden" }, 403) };
  if (auth.orgId !== orgId) return { denied: json({ error: "forbidden" }, 403) };
  return { isAdmin: false };
};

export type OrgMemberAccessResult =
  | { readonly denied: Response; readonly isAdmin?: undefined; readonly policies?: undefined }
  | { readonly denied?: undefined; readonly isAdmin: boolean; readonly policies: OrgPolicies };

/** Verify org membership/admin role via `verifyOrgAccess` plus `OrgRoom` revocation, deletion, and policy state. */
export const verifyOrgMemberAccess = async (
  env: Pick<Env, "USER_DIRECTORY" | "WORKOS_API_KEY"> & Partial<Pick<Env, "ORG_ROOMS" | "AUTH_MODE">>,
  auth: Verified,
  orgId: string,
  requireAdmin: boolean,
  allowRunner = false
): Promise<OrgMemberAccessResult> => {
  if (auth.kind === "runner") {
    if (!allowRunner) return { denied: json({ error: "forbidden" }, 403) };
    if (auth.orgId !== orgId) return { denied: json({ error: "forbidden", message: "Wrong organization." }, 403) };
  }

  let roomState: { readonly purged: boolean; readonly revoked: boolean; readonly policies: OrgPolicies } | undefined;
  if (env.ORG_ROOMS) {
    roomState = await callOrgRoom(
      env as Pick<Env, "ORG_ROOMS">,
      orgId,
      (room) => room.getOrgCloudAndVaultState(auth.userId),
      { safeToRetry: true }
    );
    if (roomState.purged) return { denied: orgGone() };
    if (roomState.revoked) {
      return {
        denied: json({ error: "membership_revoked", message: "Your organization membership was revoked." }, 403)
      };
    }
  }

  const access = await verifyOrgAccess(env, auth, orgId, requireAdmin, allowRunner);
  if (access.denied) return { denied: access.denied };
  return {
    isAdmin: access.isAdmin,
    policies: roomState?.policies ?? { ...DEFAULT_ORG_POLICIES }
  };
};
