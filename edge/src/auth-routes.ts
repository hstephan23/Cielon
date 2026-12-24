import { bearerFromRequest, verifyToken, type Verified } from "./auth";
import { forgetCard } from "./card-cache";
import { constantTimeEqual } from "./cloud/crypto";
import type { Env } from "./env";
import { orgFeatures } from "./org-features";
import { isOpenTeamCreationAllowed } from "./native-auth";
import { checkNativeDeviceNotRevoked, handleNativeAndInviteAuthRoute } from "./native-auth-routes";
import {
  captureWorkerError,
  CloudflareInternalDurableObjectError,
  OverloadedDurableObjectError,
  purgeUserErrors,
  TransientDurableObjectError
} from "./errors";
import { cleanImage } from "./image-check";
import { nameProblem, orgNameProblem } from "./names";
import { MAX_LIVE_STEP_UPS, STEP_UP_TTL_MS, newStepUpToken, stepUpHash, stepUpRequired } from "./step-up";
import {
  MAX_CREATED_ORGS_PER_USER,
  callUserDirectory,
  userDirectoryStub,
  type MemberProfile,
  type UserDirectory
} from "./user-directory";
import { callOrgRoom } from "./org-room";
import { deleteUserBlobs } from "./user-images";
import { ensureAccountPurge } from "./account-purge";
import {
  WorkOsAuthFailed,
  createOrg,
  deleteOrg,
  deleteUser,
  ensureMembership,
  exchange,
  getInvitation,
  getMembership,
  getOrganization,
  getUser,
  listInvitations,
  listInvitationsByEmail,
  listOrgMembers,
  listOrgs,
  refresh,
  removeMembership,
  renameOrg,
  resendInvitation,
  revokeInvitation,
  sendInvitation,
  setMembershipRole,
  updateUserName,
  type MembershipRef,
  type OrgMember,
  type OrgMembership,
  type WireInvitation,
  type WireProfile
} from "./workos";

const json = (value: unknown, status = 200): Response =>
  new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json" }
  });

const notConfigured = (): Response => json({ error: "workos not configured" }, 501);

const useNativeDirectory = (env: Env, caller: Verified): boolean =>
  env.AUTH_MODE === "native" ||
  caller.authMethod === "native" ||
  caller.userId.startsWith("cid_") ||
  (env.AUTH_MODE === "hybrid" && !env.WORKOS_API_KEY);

const isHybridWithWorkOs = (env: Env): boolean =>
  env.AUTH_MODE === "hybrid" && Boolean(env.WORKOS_API_KEY);

const orgLimit = (limit: number): Response => json({ error: "org_limit", limit }, 409);

const authFailed = (e: unknown): Response =>
  json({ error: e instanceof WorkOsAuthFailed ? e.message : "authentication failed" }, 401);

const bodyJson = async <T>(request: Request): Promise<T | undefined> => {
  try {
    return (await request.json()) as T;
  } catch {
    return undefined;
  }
};

const mintStepUp = async (env: Env, userId: string): Promise<{ token: string; expiresAt: number } | undefined> => {
  const directory = userDirectoryStub(env);
  if (!directory) return undefined;
  const token = newStepUpToken();
  try {
    const expiresAt = await directory.issueStepUp(userId, (await stepUpHash(token))!, STEP_UP_TTL_MS, MAX_LIVE_STEP_UPS);
    return { token, expiresAt };
  } catch (e) {
    console.warn("auth/exchange: minting a step-up failed", e instanceof Error ? e.name : "error");
    return undefined;
  }
};

export const handleAuthRoute = async (
  request: Request,
  env: Env,
  url: URL,
  ctx?: ExecutionContext
): Promise<Response | undefined> => {
  const parts = url.pathname.split("/").filter(Boolean);
  if (parts[0] !== "auth") return undefined;

  const nativeOrInvite = await handleNativeAndInviteAuthRoute(request, env, url, parts);
  if (nativeOrInvite) return nativeOrInvite;

  const apiKey = env.WORKOS_API_KEY;

  if (parts[1] === "exchange" && parts.length === 2 && request.method === "POST") {
    if (env.AUTH_MODE === "native" || !apiKey || !env.WORKOS_CLIENT_ID?.trim()) return notConfigured();
    const body = await bodyJson<{ code?: string }>(request);
    if (typeof body?.code !== "string") return json({ error: "missing code" }, 400);
    let exchanged: Awaited<ReturnType<typeof exchange>>;
    try {
      exchanged = await exchange(env, apiKey, body.code);
    } catch (e) {
      return authFailed(e);
    }
    const stepUp = await mintStepUp(env, exchanged.user.id);
    return json(stepUp ? { ...exchanged, stepUp } : exchanged);
  }

  if (parts[1] === "refresh" && parts.length === 2 && request.method === "POST") {
    if (env.AUTH_MODE === "native" || !apiKey || !env.WORKOS_CLIENT_ID?.trim()) return notConfigured();
    const body = await bodyJson<{ refreshToken?: string; organizationId?: string }>(request);
    if (typeof body?.refreshToken !== "string") return json({ error: "missing refreshToken" }, 400);
    if (body.organizationId !== undefined && typeof body.organizationId !== "string") {
      return json({ error: "missing refreshToken" }, 400);
    }
    try {
      return json(await refresh(env, apiKey, body.refreshToken, body.organizationId));
    } catch (e) {
      console.warn(
        "auth/refresh failed",
        request.headers.get("cf-connecting-ip") ?? "unknown-ip",
        `token:${body.refreshToken.slice(0, 6)}…len${body.refreshToken.length}`,
        e instanceof WorkOsAuthFailed ? e.message : String(e)
      );
      return authFailed(e);
    }
  }

  if (parts[1] === "orgs" && parts.length === 2) {
    const token = bearerFromRequest(request);
    const caller = token ? await verifyToken(env, token) : undefined;
    if (!caller) {
      if (!apiKey && env.AUTH_MODE !== "native" && env.AUTH_MODE !== "hybrid") return notConfigured();
      return json({ error: "invalid or missing bearer token" }, 401);
    }
    if (caller.kind === "runner") return json({ error: "forbidden" }, 403);
    const revoked = await checkNativeDeviceNotRevoked(env, caller);
    if (revoked) return revoked;
    const native = useNativeDirectory(env, caller);
    if (!native && !apiKey) return notConfigured();
    if (native && !env.USER_DIRECTORY) return unavailable();

    if (request.method === "GET") {
      try {
        const orgs = native
          ? await callUserDirectory(env, (d) => d.listUserOrgs(caller.userId), { safeToRetry: true })
          : await listOrgs(apiKey!, caller.userId);
        return json({
          orgs: orgs.map((org) => ({
            ...org,
            features: orgFeatures(env, { userId: caller.userId, orgId: org.organizationId })
          })),
          features: orgFeatures(env, { userId: caller.userId, orgId: caller.orgId })
        });
      } catch (e) {
        return authFailed(e);
      }
    }
    if (request.method === "POST") {
      const body = await bodyJson<{ name?: string; serverSecret?: unknown }>(request);
      if (typeof body?.name !== "string") return json({ error: "missing name" }, 400);
      if (!isOpenTeamCreationAllowed(env)) {
        const expected = env.SERVER_JOIN_SECRET?.trim();
        const provided =
          request.headers.get("x-cielon-server-secret")?.trim() ??
          (typeof body.serverSecret === "string" ? body.serverSecret.trim() : "");
        if (!expected || !provided || !constantTimeEqual(provided, expected)) {
          return json({ error: "team_creation_restricted", message: "Team creation requires a server secret on this Edge." }, 403);
        }
      }
      const trimmed = body.name.trim();
      if (trimmed.length === 0 || trimmed.length > 80) {
        return json({ error: "name must be 1-80 characters" }, 400);
      }
      const problem = orgNameProblem(trimmed);
      if (problem) return invalidName(problem);
      // Each user may administer up to MAX_CREATED_ORGS_PER_USER active orgs;
      // invitations to others as member are unaffected. The in-flight claim lock
      // ensures concurrent double-submits cannot exceed the quota or double-create.
      const claim = env.USER_DIRECTORY
        ? await callUserDirectory(env, (d) => d.claimOrgCreation(caller.userId), { safeToRetry: false })
        : undefined;
      if (claim && "error" in claim) {
        return claim.error === "org_limit" ? orgLimit(claim.limit) : busy();
      }
      const release = async () => {
        if (claim && env.USER_DIRECTORY) {
          await callUserDirectory(env, (d) => d.releaseOrgCreation(caller.userId, claim.claimId), {
            safeToRetry: false
          });
        }
      };
      let adminCount = 0;
      try {
        const existingOrgs = native
          ? await callUserDirectory(env, (d) => d.listUserOrgs(caller.userId), { safeToRetry: true })
          : await listOrgs(apiKey!, caller.userId);
        adminCount = existingOrgs.filter((m) => m.role === "admin").length;
      } catch (e) {
        await release().catch((re: unknown) =>
          console.warn("auth/orgs: releasing creation claim after listOrgs failed", String(re))
        );
        return authFailed(e);
      }
      if (adminCount >= MAX_CREATED_ORGS_PER_USER) {
        await release();
        return orgLimit(MAX_CREATED_ORGS_PER_USER);
      }
      let created: { organizationId: string; name?: string };
      try {
        created = native
          ? await callUserDirectory(env, (d) => d.createNativeOrg(caller.userId, trimmed), { safeToRetry: false })
          : await createOrg(apiKey!, caller.userId, trimmed);
      } catch (e) {
        await release().catch((re: unknown) =>
          console.warn("auth/orgs: releasing creation claim after createOrg failed", String(re))
        );
        return authFailed(e);
      }
      if (claim && env.USER_DIRECTORY) {
        await callUserDirectory(env, (d) => d.finishOrgCreation(caller.userId, claim.claimId, created.organizationId), {
          safeToRetry: false
        }).catch((e: unknown) => console.error("auth/orgs: recording a creation failed", String(e)));
      }
      return json({ organizationId: created.organizationId, ...(created.name ? { name: created.name } : {}) });
    }
  }

  if (parts[1] === "invitations" && parts.length === 2 && request.method === "GET") {
    const caller = await settingsCaller(request, env);
    if (caller instanceof Response) {
      if (!apiKey && env.AUTH_MODE !== "native" && env.AUTH_MODE !== "hybrid") return notConfigured();
      return caller;
    }
    if (useNativeDirectory(env, caller)) return json({ invitations: [] });
    if (!apiKey) return notConfigured();
    return listUserInvitations(env, apiKey, caller.userId);
  }

  if (parts[1] === "invitations" && parts.length === 4 && request.method === "POST") {
    if (!apiKey) return notConfigured();
    const caller = await settingsCaller(request, env);
    if (caller instanceof Response) return caller;
    if (parts[3] === "accept") return acceptUserInvitation(env, apiKey, caller.userId, parts[2]!);
    if (parts[3] === "decline") return declineUserInvitation(apiKey, caller.userId, parts[2]!);
  }

  if (parts[1] === "orgs" && parts.length === 4 && parts[3] === "invitations" && request.method === "POST") {
    if (!apiKey) return notConfigured();
    const token = bearerFromRequest(request);
    const caller = token ? await verifyToken(env, token) : undefined;
    if (!caller) return json({ error: "invalid or missing bearer token" }, 401);
    if (caller.kind === "runner") return json({ error: "forbidden" }, 403);
    const revoked = await checkNativeDeviceNotRevoked(env, caller);
    if (revoked) return revoked;
    return invite(request, env, apiKey, caller.userId, parts[2]!);
  }

  if (parts[1] === "avatars" && parts.length === 3 && request.method === "GET") {
    return avatar(env, parts[2]!);
  }

  if (parts[1] === "me" && parts.length === 2 && ["GET", "PATCH", "DELETE"].includes(request.method)) {
    const caller = await settingsCaller(request, env);
    if (caller instanceof Response) {
      if (!apiKey && env.AUTH_MODE !== "native" && env.AUTH_MODE !== "hybrid") return notConfigured();
      return caller;
    }
    const native = useNativeDirectory(env, caller);
    if (!native && !apiKey) return notConfigured();
    if (native) {
      if (request.method === "GET") return getNativeMe(env, url, caller.userId);
      if (request.method === "PATCH") return patchNativeMe(request, env, url, caller.userId);
      return deleteNativeMe(request, env, caller.userId);
    }
    if (request.method === "GET") return getMe(env, url, apiKey!, caller.userId);
    if (request.method === "PATCH") return patchMe(request, env, url, apiKey!, caller.userId);
    return deleteMe(request, env, apiKey!, caller.userId);
  }

  if (parts[1] === "me" && parts.length === 3 && parts[2] === "photo" && (request.method === "PUT" || request.method === "DELETE")) {
    const caller = await settingsCaller(request, env);
    if (caller instanceof Response) {
      if (!apiKey && env.AUTH_MODE !== "native" && env.AUTH_MODE !== "hybrid") return notConfigured();
      return caller;
    }
    const native = useNativeDirectory(env, caller);
    if (!native && !apiKey) return notConfigured();
    if (native) {
      return request.method === "PUT"
        ? putNativePhoto(request, env, url, caller.userId)
        : setNativePhoto(env, url, caller.userId, null);
    }
    return request.method === "PUT"
      ? putPhoto(request, env, url, apiKey!, caller.userId)
      : setPhoto(env, url, apiKey!, caller.userId, null);
  }

  if (parts[1] === "me" && parts[2] === "images" && ((parts.length === 3 && request.method === "PUT") || (parts.length === 4 && request.method === "DELETE"))) {
    const caller = await settingsCaller(request, env);
    if (caller instanceof Response) return caller;
    return request.method === "PUT" ? putImage(request, env, url, caller.userId, ctx) : deleteImage(env, caller.userId, parts[3]!);
  }

  const orgRoute = parts[1] === "orgs" ? orgSettingsRoute(parts, request.method) : undefined;
  if (orgRoute) {
    const caller = await settingsCaller(request, env);
    if (caller instanceof Response) {
      if (!apiKey && env.AUTH_MODE !== "native" && env.AUTH_MODE !== "hybrid") return notConfigured();
      return caller;
    }
    const native = useNativeDirectory(env, caller);
    if (!native && !apiKey) return notConfigured();
    if (native && !env.USER_DIRECTORY) return unavailable();
    return orgRoute({ request, env, apiKey, native, userId: caller.userId, orgId: parts[2]!, itemId: parts[4], url });
  }

  if (parts[1] === "cli" && parts[2] === "callback" && request.method === "GET") {
    return cliCallback(url);
  }

  return undefined;
};

export const MAX_NAME_LENGTH = 80;

const EXPIRED_INVITATION_DAYS = 30;

const settingsCaller = async (request: Request, env: Env) => {
  const token = bearerFromRequest(request);
  const caller = token ? await verifyToken(env, token) : undefined;
  if (!caller) return json({ error: "invalid or missing bearer token" }, 401);
  if (caller.kind === "runner") return json({ error: "forbidden" }, 403);
  const revoked = await checkNativeDeviceNotRevoked(env, caller);
  if (revoked) return revoked;
  return caller;
};

const upstream = (e: unknown, route: string): Response => {
  if (e instanceof WorkOsAuthFailed) {
    if (e.status === 422 || e.code === "invalid_request_parameters") return json({ error: "invalid" }, 400);
    console.warn(`auth/${route}: workos failed`, e.status ?? "no status", e.code ?? "no code");
  } else {
    console.warn(`auth/${route}: workos failed`, e instanceof Error ? e.name : "error");
  }
  return json({ error: "upstream" }, 502);
};

const forbidden = (): Response => json({ error: "forbidden" }, 403);
const notFound = (): Response => json({ error: "not_found" }, 404);
const invalid = (): Response => json({ error: "invalid" }, 400);
const invalidName = (reason: string): Response => json({ error: "invalid_name", reason }, 400);
const busy = (): Response => json({ error: "busy" }, 409);

const nameFrom = (body: unknown): string | undefined => {
  const name = (body as { name?: unknown } | undefined)?.name;
  if (typeof name !== "string") return undefined;
  const trimmed = name.trim();
  return trimmed.length >= 1 && trimmed.length <= MAX_NAME_LENGTH ? trimmed : undefined;
};

export const splitName = (name: string): { firstName: string; lastName: string } => {
  const match = /^(\S+)\s+([\s\S]*)$/.exec(name.trim());
  return match ? { firstName: match[1]!, lastName: match[2]!.trim() } : { firstName: name.trim(), lastName: "" };
};

const fullName = (first: string | null, last: string | null): string => [first, last].filter(Boolean).join(" ");

export const MAX_PHOTO_BYTES = 1_000_000;
export const MAX_TITLE_LENGTH = 80;
const PHOTO_KEY = /^[0-9a-f]{32}$/;
const PHOTO_CACHE = "public, max-age=31536000, immutable";
const photoObject = (key: string): string => `avatars/${key}`;
const photoUrl = (url: URL, key: string): string => `${url.origin}/auth/avatars/${key}`;

interface Own {
  readonly title: string | null;
  readonly photoKey: string | null;
}

const ownProfile = async (env: Env, userId: string): Promise<Own> => {
  const directory = userDirectoryStub(env);
  if (!directory) return { title: null, photoKey: null };
  try {
    const found = (await directory.profiles([userId]))[userId];
    return { title: found?.title ?? null, photoKey: found?.photoKey ?? null };
  } catch (e) {
    console.warn("auth/me: directory read failed", e instanceof Error ? e.name : "error");
    return { title: null, photoKey: null };
  }
};

const me = (u: WireProfile, own: Own, url: URL) => ({
  firstName: u.first_name,
  lastName: u.last_name,
  email: u.email,
  name: fullName(u.first_name, u.last_name),
  title: own.title,
  avatar: own.photoKey ? photoUrl(url, own.photoKey) : u.profile_picture_url
});

const getMe = async (env: Env, url: URL, apiKey: string, userId: string): Promise<Response> => {
  let user: WireProfile;
  try {
    user = await getUser(apiKey, userId);
  } catch (e) {
    return upstream(e, "me");
  }
  return json(me(user, await ownProfile(env, userId), url));
};

const titleFrom = (value: unknown): string | null | undefined => {
  if (value === null) return null;
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  if (trimmed.length > MAX_TITLE_LENGTH) return undefined;
  return trimmed === "" ? null : trimmed;
};

/** `write` against the directory's row for the caller, recording them from
 * WorkOS's already-fetched profile when their webhook hasn't landed yet.
 * Undefined when there's no directory, or it won't take them (deleted). */
const withRecorded = async <T>(
  env: Env,
  user: WireProfile,
  write: (directory: NonNullable<ReturnType<typeof userDirectoryStub>>) => Promise<T | undefined>
): Promise<T | undefined> => {
  if (!env.USER_DIRECTORY) return undefined;
  const first = await callUserDirectory(env, write, { safeToRetry: false });
  if (first !== undefined) return first;
  await callUserDirectory(env, (d) => d.upsert(user), { safeToRetry: false });
  return callUserDirectory(env, write, { safeToRetry: false });
};

const unavailable = (): Response => json({ error: "unavailable" }, 503);

const putPhoto = async (request: Request, env: Env, url: URL, apiKey: string, userId: string): Promise<Response> => {
  const body = await imageBody(request);
  if (body instanceof Response) return body;
  const [type, bytes] = body;
  const key = newPhotoKey();
  await env.BLOBS.put(photoObject(key), bytes, { httpMetadata: { contentType: type, cacheControl: PHOTO_CACHE } });
  const answer = await setPhoto(env, url, apiKey, userId, key);
  if (answer.status !== 200) await env.BLOBS.delete(photoObject(key));
  return answer;
};

const imageBody = async (request: Request): Promise<[string, Uint8Array] | Response> => {
  const type = request.headers.get("content-type")?.split(";")[0]?.trim().toLowerCase() ?? "";
  if (type !== "image/png" && type !== "image/jpeg") return invalid();
  if (Number(request.headers.get("content-length") ?? "0") > MAX_PHOTO_BYTES) return json({ error: "too_large" }, 413);
  const bytes = new Uint8Array(await request.arrayBuffer());
  if (bytes.length > MAX_PHOTO_BYTES) return json({ error: "too_large" }, 413);
  const clean = cleanImage(type, bytes);
  if (!clean) return invalid();
  return [type, clean];
};

const newPhotoKey = (): string => [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");

const putImage = async (
  request: Request,
  env: Env,
  url: URL,
  userId: string,
  ctx?: ExecutionContext
): Promise<Response> => {
  const body = await imageBody(request);
  if (body instanceof Response) return body;
  const [type, bytes] = body;
  const key = newPhotoKey();
  // Counted against the owner's quota first (user-directory.ts `reserveImage`),
  // so it's theirs to account for, and goes with their account.
  if (!env.USER_DIRECTORY) return unavailable();
  const rollbackImage = async (reason: string): Promise<void> => {
    await callUserDirectory(env, (d) => d.dropImage(userId, key), { safeToRetry: false }).catch((rollbackErr: unknown) => {
      console.error(reason, key, String(rollbackErr));
      if (ctx) {
        ctx.waitUntil(
          captureWorkerError(env, rollbackErr, {
            handler: "fetch",
            method: request.method,
            path: url.pathname,
            host: url.hostname,
            severity:
              rollbackErr instanceof TransientDurableObjectError ||
              rollbackErr instanceof OverloadedDurableObjectError ||
              rollbackErr instanceof CloudflareInternalDurableObjectError
                ? "warning"
                : "error"
          })
        );
      }
    });
  };
  let reserved: Awaited<ReturnType<DurableObjectStub<UserDirectory>["reserveImage"]>>;
  try {
    reserved = await callUserDirectory(env, (d) => d.reserveImage(userId, key, bytes.length), { safeToRetry: false });
  } catch (e) {
    await rollbackImage("me/images: releasing image quota after reserveImage failed");
    throw e;
  }
  switch (reserved) {
    case "ok":
      break;
    case "too_many":
      return json({ error: "too_many_images" }, 409);
    case "too_large":
      return json({ error: "image_quota" }, 413);
    case "rate_limited":
      return json({ error: "rate_limited" }, 429);
    case "deleted_user":
      return forbidden();
  }
  try {
    await env.BLOBS.put(photoObject(key), bytes, {
      httpMetadata: { contentType: type, cacheControl: PHOTO_CACHE },
      customMetadata: { owner: userId, kind: "image" }
    });
  } catch (e) {
    await rollbackImage("me/images: releasing image quota after R2 put failed");
    throw e;
  }
  return json({ key, url: photoUrl(url, key) });
};

const deleteImage = async (env: Env, userId: string, key: string): Promise<Response> => {
  if (!PHOTO_KEY.test(key)) return notFound();
  const object = await env.BLOBS.head(photoObject(key));
  if (object) {
    if (object.customMetadata?.owner !== userId || object.customMetadata?.kind !== "image") return notFound();
    await env.BLOBS.delete(photoObject(key));
    if (env.USER_DIRECTORY) {
      await callUserDirectory(env, (d) => d.dropImage(userId, key), { safeToRetry: false });
    }
    return json({ ok: true });
  }
  if (env.USER_DIRECTORY) {
    // If a prior delete removed the R2 blob and disconnected before `dropImage`
    // applied, let the authenticated owner reconcile their active reservation
    // for the same key so repeated deletes finish quota cleanup cleanly.
    const dropped = await callUserDirectory(env, (d) => d.dropImage(userId, key), { safeToRetry: false });
    if (dropped) return json({ ok: true });
  }
  return notFound();
};

const setPhoto = async (env: Env, url: URL, apiKey: string, userId: string, key: string | null): Promise<Response> => {
  let user: WireProfile;
  try {
    user = await getUser(apiKey, userId);
  } catch (e) {
    return upstream(e, "me/photo");
  }
  const set = await withRecorded(env, user, (d) => d.setPhoto(userId, key));
  if (!set) return unavailable();
  if (set.replaced && set.replaced !== key) await env.BLOBS.delete(photoObject(set.replaced));
  return json(me(user, { ...(await ownProfile(env, userId)), photoKey: key }, url));
};

const avatar = async (env: Env, key: string): Promise<Response> => {
  if (!PHOTO_KEY.test(key)) return notFound();
  const object = await env.BLOBS.get(photoObject(key));
  if (!object) return notFound();
  return new Response(object.body, {
    headers: {
      "content-type": object.httpMetadata?.contentType ?? "image/png",
      "cache-control": PHOTO_CACHE,
      "x-content-type-options": "nosniff",
      "content-security-policy": "default-src 'none'; sandbox"
    }
  });
};

const confirms = (confirm: string, email: string | null | undefined): boolean =>
  !!email && confirm.trim().toLowerCase() === email.trim().toLowerCase();

const deleteMe = async (request: Request, env: Env, apiKey: string, userId: string): Promise<Response> => {
  const body = await bodyJson<{ confirm?: unknown; stepUp?: unknown }>(request);
  const confirm = body?.confirm;
  if (typeof confirm !== "string" || confirm.trim() === "") return invalid();
  let user: WireProfile;
  try {
    user = await getUser(apiKey, userId);
  } catch (e) {
    if (e instanceof WorkOsAuthFailed && e.status === 404) return finishDeleted(env, userId, confirm);
    return upstream(e, "me");
  }
  if (!confirms(confirm, user.email)) return invalid();
  // A bearer alone never deletes an account: a fresh sign-in's ticket
  // (step-up.ts) does. Checked here, used up by the tombstone.
  if (!env.USER_DIRECTORY) return unavailable();
  const stepUp = await stepUpHash(body?.stepUp);
  if (!(await callUserDirectory(env, (d) => d.hasStepUp(userId, stepUp), { safeToRetry: true }))) {
    return stepUpRequired();
  }
  let workosOrgs: Awaited<ReturnType<typeof listOrgs>>;
  try {
    workosOrgs = await listOrgs(apiKey, userId);
  } catch (e) {
    return upstream(e, "me");
  }
  const hybrid = isHybridWithWorkOs(env);
  const workosOrgIds = new Set(workosOrgs.map((o) => o.organizationId));
  let orgs: OrgMembership[] = workosOrgs;
  if (hybrid && env.USER_DIRECTORY) {
    let nativeOrgs: OrgMembership[];
    try {
      nativeOrgs = await callUserDirectory(env, (d) => d.listUserOrgs(userId), { safeToRetry: true });
    } catch {
      return unavailable();
    }
    const merged = new Map<string, OrgMembership>();
    for (const o of workosOrgs) merged.set(o.organizationId, o);
    for (const o of nativeOrgs) {
      const existing = merged.get(o.organizationId);
      if (!existing) {
        merged.set(o.organizationId, o);
      } else if (existing.role !== "admin" && o.role === "admin") {
        merged.set(o.organizationId, { ...existing, role: "admin" });
      }
    }
    orgs = [...merged.values()];
  }
  const locked = await lockOrgs(env, orgs.filter((o) => o.role === "admin").map((o) => o.organizationId));
  if (!locked) return busy();
  try {
    const alone: string[] = [];
    try {
      for (const org of orgs) {
        const members =
          hybrid && env.USER_DIRECTORY
            ? await unionHybridOrgMembers(env, apiKey, org.organizationId, false)
            : await listOrgMembers(apiKey, org.organizationId);
        const self = members.find((m) => m.userId === userId);
        if (hybrid && !self) continue;
        const others = members.filter((m) => m.userId !== userId);
        const selfRole = self ? self.role : org.role;
        if (others.length === 0) {
          alone.push(org.organizationId);
        } else if (selfRole === "admin" && !others.some((m) => m.role === "admin")) {
          return json({ error: "last_admin", organization: org.name }, 409);
        }
      }
    } catch (e) {
      return upstream(e, "me");
    }
    let photoKey: string | null = null;
    try {
      photoKey = await callUserDirectory(env, (d) => d.photoKey(userId), { safeToRetry: true });
    } catch {
    }
    try {
      for (const organizationId of alone) {
        if (!hybrid || workosOrgIds.has(organizationId)) {
          await deleteOrg(apiKey, organizationId);
        }
      }
      await deleteUser(apiKey, userId);
    } catch (e) {
      return upstream(e, "me");
    }
    const deletedAt = new Date().toISOString();
    const aloneSet = new Set(alone);
    for (const organizationId of alone) {
      if (env.USER_DIRECTORY) {
        await callUserDirectory(
          env,
          (d) =>
            d.removeOrganization(
              {
                id: organizationId,
                name: "",
                external_id: null,
                domains: [],
                created_at: deletedAt,
                updated_at: deletedAt
              },
              deletedAt
            ),
          { safeToRetry: false }
        ).catch(() => undefined);
      }
      if (env.ORG_ROOMS) {
        await callOrgRoom(env, organizationId, (r) => r.purgeOrg(), { safeToRetry: false }).catch(() => undefined);
      }
      if (env.ORG_PURGE) {
        await env.ORG_PURGE.create({
          id: `orgdel_${crypto.randomUUID().replace(/-/g, "")}`,
          params: { orgId: organizationId, memberUserIds: [userId], requestedBy: userId }
        }).catch((e: unknown) => console.warn("auth/me: starting ORG_PURGE failed", String(e)));
      }
    }
    if (env.USER_DIRECTORY) {
      await callUserDirectory(env, (d) => d.markUserMembershipsDeleted(userId, deletedAt), {
        safeToRetry: false
      }).catch(() => undefined);
    }
    for (const org of orgs) {
      if (aloneSet.has(org.organizationId) || !env.ORG_ROOMS) continue;
      await callOrgRoom(env, org.organizationId, (r) => r.onMemberRevoked(userId, { accountPurged: true }), {
        safeToRetry: false
      }).catch(
        (e: unknown) => console.warn("auth/me: org room revocation failed", String(e))
      );
    }
    await tombstone(env, user, photoKey);
    await ensureAccountPurge(env, {
      userId,
      orgIds: orgs.map((o) => o.organizationId),
      source: "self",
      requestedBy: "self",
      email: user.email
    }).catch((e) => console.warn("auth/me: starting the account purge failed", e instanceof Error ? e.message : "error"));
    return json({ ok: true });
  } finally {
    await locked.release();
  }
};

export const lockOrgs = async (
  env: Env,
  orgIds: readonly string[]
): Promise<{ release: () => Promise<void> } | undefined> => {
  const noop = { release: async () => {} };
  if (!env.USER_DIRECTORY || orgIds.length === 0) return noop;
  const holder = crypto.randomUUID();
  const taken: string[] = [];
  const release = async () => {
    for (const orgId of taken) {
      await callUserDirectory(env, (d) => d.unlockOrg(orgId, holder), { safeToRetry: false }).catch(() => undefined);
    }
  };
  for (const orgId of [...new Set(orgIds)].sort()) {
    let acquired: boolean;
    try {
      acquired = await callUserDirectory(env, (d) => d.lockOrg(orgId, holder), { safeToRetry: false });
    } catch (err) {
      taken.push(orgId);
      await release();
      throw err;
    }
    if (!acquired) {
      await release();
      return undefined;
    }
    taken.push(orgId);
  }
  return { release };
};

const tombstone = async (env: Env, user: WireProfile, photoKey: string | null): Promise<void> => {
  const directory = userDirectoryStub(env);
  let images: string[] = [];
  if (directory) {
    try {
      images = await directory.takeImages(user.id);
      const username = await directory.remove(user, new Date().toISOString());
      if (username) await forgetCard(username);
    } catch (e) {
      console.warn("auth/me: directory tombstone failed", e instanceof Error ? e.name : "error");
    }
  }
  await deleteUserBlobs(env, user.id, photoKey, images);
  await purgeUserErrors(env, user.id);
};

const finishDeleted = async (env: Env, userId: string, confirm: string): Promise<Response> => {
  const directory = userDirectoryStub(env);
  if (!directory) return json({ ok: true });
  let live: MemberProfile | undefined;
  let photoKey: string | null = null;
  try {
    live = (await directory.profiles([userId]))[userId];
    photoKey = await directory.photoKey(userId);
  } catch (e) {
    console.warn("auth/me: directory read failed", e instanceof Error ? e.name : "error");
    return unavailable();
  }
  let orgIds: string[] = [];
  try {
    orgIds = await directory.knownOrgIds(userId);
  } catch {
  }
  const deletedAt = new Date().toISOString();
  if (orgIds.length > 0) {
    await directory.markUserMembershipsDeleted(userId, deletedAt).catch(() => undefined);
  }
  if (live) {
    if (live.email && !confirms(confirm, live.email)) return invalid();
    await tombstone(
      env,
      { id: userId, email: "", first_name: null, last_name: null, profile_picture_url: null, created_at: deletedAt, updated_at: deletedAt },
      photoKey
    );
  } else {
    let images: string[] = [];
    try {
      images = await directory.takeImages(userId);
    } catch {
    }
    await deleteUserBlobs(env, userId, photoKey, images);
    await purgeUserErrors(env, userId);
  }
  if (env.ORG_ROOMS) {
    for (const orgId of orgIds) {
      await callOrgRoom(env, orgId, (r) => r.onMemberRevoked(userId, { accountPurged: true }), {
        safeToRetry: false
      }).catch(() => undefined);
    }
  }
  await ensureAccountPurge(env, { userId, orgIds: [], source: "self", requestedBy: "self" }).catch((e) =>
    console.warn("auth/me: starting the account purge failed", e instanceof Error ? e.message : "error")
  );
  return json({ ok: true });
};

const patchMe = async (request: Request, env: Env, url: URL, apiKey: string, userId: string): Promise<Response> => {
  const body = await bodyJson<Record<string, unknown>>(request);
  const hasName = !!body && typeof body === "object" && "name" in body;
  const hasTitle = !!body && typeof body === "object" && "title" in body;
  if (!hasName && !hasTitle) return invalid();
  const name = hasName ? nameFrom(body) : undefined;
  if (hasName && !name) return invalid();
  const problem = name ? nameProblem(name) : undefined;
  if (problem) return invalidName(problem);
  const title = hasTitle ? titleFrom(body!.title) : undefined;
  if (hasTitle && title === undefined) return invalid();
  let user: WireProfile;
  try {
    if (name) {
      const { firstName, lastName } = splitName(name);
      user = await updateUserName(apiKey, userId, firstName, lastName);
    } else {
      user = await getUser(apiKey, userId);
    }
  } catch (e) {
    return upstream(e, "me");
  }
  if (hasTitle) {
    const set = await withRecorded(env, user, async (d) => ((await d.setTitle(userId, title ?? null)) ? true : undefined));
    if (!set) return unavailable();
  }
  if (!name) return json(me(user, await ownProfile(env, userId), url));
  const directory = userDirectoryStub(env);
  if (directory) {
    try {
      if (await directory.upsert(user)) {
        const username = await directory.username(userId);
        if (username) await forgetCard(username);
      }
    } catch (e) {
      console.warn("auth/me: directory update failed", e instanceof Error ? e.name : "error");
    }
  }
  return json(me(user, await ownProfile(env, userId), url));
};

const nativeMeBody = (
  p: {
    readonly id: string;
    readonly email: string | null;
    readonly firstName: string | null;
    readonly lastName: string | null;
    readonly profilePictureUrl: string | null;
    readonly title: string | null;
    readonly photoKey: string | null;
  },
  url: URL
) => ({
  id: p.id,
  firstName: p.firstName,
  lastName: p.lastName,
  email: p.email,
  name: fullName(p.firstName, p.lastName),
  title: p.title,
  avatar: p.photoKey ? photoUrl(url, p.photoKey) : p.profilePictureUrl
});

const getNativeMe = async (env: Env, url: URL, userId: string): Promise<Response> => {
  if (!env.USER_DIRECTORY) return unavailable();
  const profile = await callUserDirectory(env, (d) => d.getNativeUser(userId), { safeToRetry: true });
  if (!profile) return notFound();
  return json(nativeMeBody(profile, url));
};

const patchNativeMe = async (request: Request, env: Env, url: URL, userId: string): Promise<Response> => {
  if (!env.USER_DIRECTORY) return unavailable();
  const body = await bodyJson<Record<string, unknown>>(request);
  const hasName = !!body && typeof body === "object" && "name" in body;
  const hasTitle = !!body && typeof body === "object" && "title" in body;
  if (!hasName && !hasTitle) return invalid();
  const name = hasName ? nameFrom(body) : undefined;
  if (hasName && !name) return invalid();
  const problem = name ? nameProblem(name) : undefined;
  if (problem) return invalidName(problem);
  const title = hasTitle ? titleFrom(body!.title) : undefined;
  if (hasTitle && title === undefined) return invalid();

  let profile = await callUserDirectory(env, (d) => d.getNativeUser(userId), { safeToRetry: true });
  if (!profile) return notFound();
  if (name) {
    const { firstName, lastName } = splitName(name);
    const updated = await callUserDirectory(env, (d) => d.updateNativeUserName(userId, firstName, lastName), {
      safeToRetry: false
    });
    if (!updated) return notFound();
    profile = updated;
    if (profile.username) await forgetCard(profile.username);
  }
  if (hasTitle) {
    const ok = await callUserDirectory(env, (d) => d.setTitle(userId, title ?? null), { safeToRetry: false });
    if (!ok) return notFound();
    const refreshed = await callUserDirectory(env, (d) => d.getNativeUser(userId), { safeToRetry: true });
    if (refreshed) profile = refreshed;
  }
  return json(nativeMeBody(profile, url));
};

const putNativePhoto = async (request: Request, env: Env, url: URL, userId: string): Promise<Response> => {
  const body = await imageBody(request);
  if (body instanceof Response) return body;
  const [type, bytes] = body;
  const key = newPhotoKey();
  await env.BLOBS.put(photoObject(key), bytes, { httpMetadata: { contentType: type, cacheControl: PHOTO_CACHE } });
  const answer = await setNativePhoto(env, url, userId, key);
  if (answer.status !== 200) await env.BLOBS.delete(photoObject(key));
  return answer;
};

const setNativePhoto = async (env: Env, url: URL, userId: string, key: string | null): Promise<Response> => {
  if (!env.USER_DIRECTORY) return unavailable();
  const set = await callUserDirectory(env, (d) => d.setPhoto(userId, key), { safeToRetry: false });
  if (!set) return notFound();
  if (set.replaced && set.replaced !== key) await env.BLOBS.delete(photoObject(set.replaced));
  const profile = await callUserDirectory(env, (d) => d.getNativeUser(userId), { safeToRetry: true });
  if (!profile) return notFound();
  return json(nativeMeBody(profile, url));
};

const deleteNativeMe = async (request: Request, env: Env, userId: string): Promise<Response> => {
  if (!env.USER_DIRECTORY) return unavailable();
  const body = await bodyJson<{ confirm?: unknown; stepUp?: unknown }>(request);
  const confirm = body?.confirm;
  if (typeof confirm !== "string" || confirm.trim() === "") return invalid();
  const profile = await callUserDirectory(env, (d) => d.getNativeUser(userId), { safeToRetry: true });
  if (!profile) return notFound();
  const expectedConfirm = profile.email ?? profile.id;
  if (!confirms(confirm, expectedConfirm)) return invalid();

  const stepUp = await stepUpHash(body?.stepUp);
  if (!(await callUserDirectory(env, (d) => d.hasStepUp(userId, stepUp), { safeToRetry: true }))) {
    return stepUpRequired();
  }
  const orgs = await callUserDirectory(env, (d) => d.listUserOrgs(userId), { safeToRetry: true });
  const hybrid = isHybridWithWorkOs(env);
  const locked = await lockOrgs(env, orgs.filter((o) => o.role === "admin").map((o) => o.organizationId));
  if (!locked) return busy();
  try {
    const alone: string[] = [];
    try {
      for (const org of orgs) {
        const members = hybrid
          ? await unionHybridOrgMembers(env, env.WORKOS_API_KEY!, org.organizationId, true)
          : await callUserDirectory(env, (d) => d.listNativeOrgMembers(org.organizationId), { safeToRetry: true });
        const others = members.filter((m) => m.userId !== userId);
        if (others.length === 0) {
          alone.push(org.organizationId);
        } else if (org.role === "admin" && !others.some((m) => m.role === "admin")) {
          return json({ error: "last_admin", organization: org.name }, 409);
        }
      }
    } catch (e) {
      return upstream(e, "me");
    }
    const photoKey = profile.photoKey;
    const deletedAt = new Date().toISOString();
    const aloneSet = new Set(alone);
    for (const organizationId of alone) {
      if (hybrid) {
        await deleteOrg(env.WORKOS_API_KEY!, organizationId).catch((e: unknown) =>
          console.warn("auth/me: workos org delete mirror failed", e instanceof Error ? e.name : "error")
        );
      }
      await callUserDirectory(
        env,
        (d) =>
          d.removeOrganization(
            {
              id: organizationId,
              name: "",
              external_id: null,
              domains: [],
              created_at: deletedAt,
              updated_at: deletedAt
            },
            deletedAt
          ),
        { safeToRetry: false }
      ).catch(() => undefined);
      if (env.ORG_ROOMS) {
        await callOrgRoom(env, organizationId, (r) => r.purgeOrg(), { safeToRetry: false }).catch(() => undefined);
      }
      if (env.ORG_PURGE) {
        await env.ORG_PURGE.create({
          id: `orgdel_${crypto.randomUUID().replace(/-/g, "")}`,
          params: { orgId: organizationId, memberUserIds: [userId], requestedBy: userId }
        }).catch((e: unknown) => console.warn("auth/me: starting ORG_PURGE failed", String(e)));
      }
    }
    await callUserDirectory(env, (d) => d.markUserMembershipsDeleted(userId, deletedAt), {
      safeToRetry: false
    }).catch(() => undefined);
    for (const org of orgs) {
      if (aloneSet.has(org.organizationId) || !env.ORG_ROOMS) continue;
      await callOrgRoom(env, org.organizationId, (r) => r.onMemberRevoked(userId, { accountPurged: true }), {
        safeToRetry: false
      }).catch(
        (e: unknown) => console.warn("auth/me: org room revocation failed", String(e))
      );
    }
    await tombstone(
      env,
      {
        id: userId,
        email: profile.email ?? "",
        first_name: profile.firstName,
        last_name: profile.lastName,
        profile_picture_url: profile.profilePictureUrl,
        created_at: profile.createdAt,
        updated_at: deletedAt
      },
      photoKey
    );
    await ensureAccountPurge(env, {
      userId,
      orgIds: orgs.map((o) => o.organizationId),
      source: "self",
      requestedBy: "self",
      ...(profile.email ? { email: profile.email } : {})
    }).catch((e) => console.warn("auth/me: starting the account purge failed", e instanceof Error ? e.message : "error"));
    return json({ ok: true });
  } finally {
    await locked.release();
  }
};

interface OrgContext {
  readonly request: Request;
  readonly env: Env;
  readonly apiKey: string | undefined;
  readonly native: boolean;
  readonly userId: string;
  readonly orgId: string;
  readonly itemId: string | undefined;
  readonly url: URL;
}

type OrgHandler = (ctx: OrgContext) => Promise<Response>;

const orgSettingsRoute = (parts: readonly string[], method: string): OrgHandler | undefined => {
  const [, , , kind, , action] = parts;
  if (parts.length === 3 && method === "PATCH") return patchOrg;
  if (parts.length === 3 && method === "DELETE") return deleteOrgRoute;
  if (kind === "leave" && parts.length === 4 && method === "POST") return leaveOrg;
  if (kind === "members") {
    if (parts.length === 4 && method === "GET") return listMembers;
    if (parts.length === 5 && method === "PATCH") return patchMember;
    if (parts.length === 5 && method === "DELETE") return removeMember;
  }
  if (kind === "invitations") {
    if (parts.length === 4 && method === "GET") return listOrgInvitations;
    if (parts.length === 5 && method === "DELETE") return revokeOrgInvitation;
    if (parts.length === 6 && action === "resend" && method === "POST") return resendOrgInvitation;
  }
  return undefined;
};

const listWorkOsOrgMembersSafe = async (apiKey: string, orgId: string): Promise<OrgMember[]> => {
  try {
    return await listOrgMembers(apiKey, orgId);
  } catch (e) {
    if (e instanceof WorkOsAuthFailed && e.status === 404) return [];
    throw e;
  }
};

/** Union active members across WorkOS and `UserDirectory` in hybrid mode.
 *  - Active `UserDirectory` rows are always included.
 *  - A WorkOS member who also has an active `UserDirectory` row is merged by `userId`
 *    with effective admin requiring BOTH stores to agree on `"admin"` (matching `gate()`).
 *  - A WorkOS member who was recorded in `UserDirectory` for this org but is no longer
 *    active there (tombstoned / inactivated / deleted) is excluded. */
const unionHybridOrgMembers = async (
  env: Env,
  apiKey: string,
  orgId: string,
  preferNativeIds: boolean
): Promise<OrgMember[]> => {
  if (!env.USER_DIRECTORY) return listWorkOsOrgMembersSafe(apiKey, orgId);
  const [workosMembers, nativeMembers, recordedIds] = await Promise.all([
    listWorkOsOrgMembersSafe(apiKey, orgId),
    callUserDirectory(env, (d) => d.listNativeOrgMembers(orgId), { safeToRetry: true }),
    callUserDirectory(env, (d) => d.orgMemberIds(orgId), { safeToRetry: true })
  ]);
  const recordedSet = new Set(recordedIds);
  const nativeByUser = new Map<string, OrgMember>();
  const byUser = new Map<string, OrgMember>();
  for (const m of nativeMembers) {
    const entry: OrgMember = {
      membershipId: m.membershipId,
      userId: m.userId,
      role: m.role,
      status: m.status,
      createdAt: m.createdAt
    };
    nativeByUser.set(m.userId, entry);
    byUser.set(m.userId, entry);
  }
  for (const w of workosMembers) {
    const native = nativeByUser.get(w.userId);
    if (native) {
      const effectiveRole =
        w.role === "admin" && native.role === "admin"
          ? "admin"
          : native.role === "admin"
            ? w.role
            : native.role;
      byUser.set(w.userId, {
        membershipId: preferNativeIds ? native.membershipId : w.membershipId,
        userId: w.userId,
        role: effectiveRole,
        status: w.status,
        createdAt: preferNativeIds ? native.createdAt : w.createdAt
      });
    } else if (!recordedSet.has(w.userId)) {
      byUser.set(w.userId, w);
    }
  }
  return [...byUser.values()];
};

/** Enforce `UserDirectory` and `OrgRoom` revocations / demotions for WorkOS callers
 *  in `AUTH_MODE=hybrid` so native admin actions take effect immediately even if
 *  WorkOS has not yet reflected the change. */
const hybridDirectoryRefusal = async (
  env: Env,
  orgId: string,
  userId: string,
  admin: boolean
): Promise<Response | undefined> => {
  if (!isHybridWithWorkOs(env)) return undefined;
  if (env.USER_DIRECTORY) {
    let status: Awaited<ReturnType<DurableObjectStub<UserDirectory>["orgMembershipStatus"]>>;
    try {
      status = await callUserDirectory(env, (d) => d.orgMembershipStatus(orgId, userId), {
        safeToRetry: true
      });
    } catch {
      return unavailable();
    }
    if (status.orgDeleted || status.memberDeleted) return forbidden();
    if (status.memberStatus !== null && status.memberStatus !== "active") return forbidden();
    if (admin && status.memberStatus === "active" && status.memberRole !== "admin") return forbidden();
  }
  if (env.ORG_ROOMS) {
    let roomState: { readonly purged: boolean; readonly revoked: boolean };
    try {
      roomState = await callOrgRoom(env, orgId, (r) => r.getOrgCloudAndVaultState(userId), {
        safeToRetry: true
      });
    } catch {
      return unavailable();
    }
    if (roomState.purged || roomState.revoked) return forbidden();
  }
  return undefined;
};

const ctxListUserOrgs = async (ctx: OrgContext): Promise<OrgMembership[]> =>
  ctx.native
    ? callUserDirectory(ctx.env, (d) => d.listUserOrgs(ctx.userId), { safeToRetry: true })
    : listOrgs(ctx.apiKey!, ctx.userId);

const ctxListOrgMembers = async (ctx: OrgContext): Promise<OrgMember[]> => {
  if (isHybridWithWorkOs(ctx.env) && ctx.env.USER_DIRECTORY) {
    return unionHybridOrgMembers(ctx.env, ctx.apiKey!, ctx.orgId, ctx.native);
  }
  return ctx.native
    ? callUserDirectory(ctx.env, (d) => d.listNativeOrgMembers(ctx.orgId), { safeToRetry: true })
    : listOrgMembers(ctx.apiKey!, ctx.orgId);
};

const gate = async (ctx: OrgContext, admin: boolean): Promise<Response | undefined> => {
  try {
    const membership = (await ctxListUserOrgs(ctx)).find((m) => m.organizationId === ctx.orgId);
    if (!membership || (admin && membership.role !== "admin")) return forbidden();
  } catch (e) {
    return authFailed(e);
  }
  if (!ctx.native) {
    const refused = await hybridDirectoryRefusal(ctx.env, ctx.orgId, ctx.userId, admin);
    if (refused) return refused;
  }
  return undefined;
};

const patchOrg: OrgHandler = async (ctx) => {
  const name = nameFrom(await bodyJson<unknown>(ctx.request));
  if (!name) return invalid();
  const problem = orgNameProblem(name);
  if (problem) return invalidName(problem);
  const refused = await gate(ctx, true);
  if (refused) return refused;
  if (ctx.native) {
    const renamed = await callUserDirectory(ctx.env, (d) => d.renameNativeOrg(ctx.orgId, name), {
      safeToRetry: false
    });
    return renamed ? json(renamed) : notFound();
  }
  try {
    return json(await renameOrg(ctx.apiKey!, ctx.orgId, name));
  } catch (e) {
    return upstream(e, "orgs");
  }
};

const listMembers: OrgHandler = async (ctx) => {
  const refused = await gate(ctx, false);
  if (refused) return refused;
  const multiplayer = orgFeatures(ctx.env, { userId: ctx.userId, orgId: ctx.orgId }).multiplayer;
  if (ctx.native) {
    const nativeMembers = await callUserDirectory(ctx.env, (d) => d.listNativeOrgMembers(ctx.orgId), {
      safeToRetry: true
    });
    return json({
      members: nativeMembers.map((m) => ({
        id: m.membershipId,
        userId: m.userId,
        name: fullName(m.firstName, m.lastName) || null,
        email: m.email,
        role: m.role,
        you: m.userId === ctx.userId,
        avatar: m.photoKey ? photoUrl(ctx.url, m.photoKey) : m.profilePictureUrl,
        title: m.title,
        username: m.username,
        joinedAt: m.createdAt
      }))
    });
  }
  let members: OrgMember[];
  try {
    members = await listOrgMembers(ctx.apiKey!, ctx.orgId);
  } catch (e) {
    return upstream(e, "members");
  }
  const directory = userDirectoryStub(ctx.env);
  let known: Record<string, MemberProfile> = {};
  if (directory) {
    try {
      known = await directory.profiles(members.map((m) => m.userId));
    } catch (e) {
      console.warn("auth/members: directory read failed", e instanceof Error ? e.name : "error");
    }
  }
  const missing = [...new Set(members.map((m) => m.userId).filter((id) => !known[id]))];
  const fetched = await Promise.allSettled(missing.map((id) => getUser(ctx.apiKey!, id)));
  const fromWorkOs = new Map<string, MemberProfile>();
  fetched.forEach((result, i) => {
    if (result.status === "fulfilled") {
      const u = result.value;
      fromWorkOs.set(missing[i]!, {
        email: u.email,
        firstName: u.first_name,
        lastName: u.last_name,
        profilePictureUrl: u.profile_picture_url,
        username: null,
        title: null,
        photoKey: null
      });
    }
  });
  if (fetched.some((r) => r.status === "rejected")) console.warn("auth/members: some profiles unavailable");
  return json({
    members: members.map((m) => {
      const profile = known[m.userId] ?? fromWorkOs.get(m.userId);
      return {
        // Keep the membership key for admin actions. Chat ACLs use the account key.
        id: m.membershipId,
        ...(multiplayer ? { userId: m.userId } : {}),
        name: (profile && fullName(profile.firstName, profile.lastName)) || null,
        email: profile?.email ?? null,
        role: m.role,
        you: m.userId === ctx.userId,
        avatar: profile?.photoKey ? photoUrl(ctx.url, profile.photoKey) : (profile?.profilePictureUrl ?? null),
        title: profile?.title ?? null,
        username: profile?.username ?? null,
        joinedAt: m.createdAt
      };
    })
  });
};

const otherMembership = async (ctx: OrgContext): Promise<MembershipRef | Response> => {
  let membership: MembershipRef | undefined;
  try {
    if (ctx.native) {
      membership = await callUserDirectory(ctx.env, (d) => d.getNativeMembership(ctx.itemId!), { safeToRetry: true });
      if (!membership && isHybridWithWorkOs(ctx.env)) {
        membership = await getMembership(ctx.apiKey!, ctx.itemId!);
      }
    } else {
      membership = await getMembership(ctx.apiKey!, ctx.itemId!);
      if (!membership && isHybridWithWorkOs(ctx.env) && ctx.env.USER_DIRECTORY) {
        membership = await callUserDirectory(ctx.env, (d) => d.getNativeMembership(ctx.itemId!), { safeToRetry: true });
      }
    }
  } catch (e) {
    return upstream(e, "members");
  }
  if (!membership || membership.organizationId !== ctx.orgId) return notFound();
  if (membership.userId === ctx.userId) return json({ error: "self" }, 400);
  return membership;
};

const removeDirectoryMembershipsForUser = async (
  env: Env,
  membership: {
    readonly membershipId: string;
    readonly organizationId: string;
    readonly userId: string;
    readonly role: string | null;
    readonly status: string;
    readonly createdAt: string;
  },
  now: string,
  swallowErrors: boolean
): Promise<void> => {
  if (!env.USER_DIRECTORY) return;
  const run = async () => {
    const active = await callUserDirectory(env, (d) => d.listNativeOrgMembers(membership.organizationId), {
      safeToRetry: true
    });
    const matching = active.filter((m) => m.userId === membership.userId);
    if (matching.length > 0) {
      for (const row of matching) {
        await callUserDirectory(env, (d) => d.removeNativeMembership(row.membershipId, now), {
          safeToRetry: false
        });
      }
      return;
    }
    await callUserDirectory(
      env,
      (d) =>
        d.removeMembership(
          {
            id: membership.membershipId,
            organization_id: membership.organizationId,
            user_id: membership.userId,
            role: membership.role,
            status: "inactive",
            created_at: membership.createdAt,
            updated_at: now
          },
          now
        ),
      { safeToRetry: false }
    );
  };
  if (swallowErrors) {
    await run().catch((e: unknown) =>
      console.warn("auth/orgs: membership tombstone failed", e instanceof Error ? e.name : "error")
    );
  } else {
    await run();
  }
};

const setDirectoryRoleForUser = async (
  env: Env,
  membership: MembershipRef,
  role: string,
  swallowErrors: boolean
): Promise<void> => {
  if (!env.USER_DIRECTORY) return;
  const run = async () => {
    const active = await callUserDirectory(env, (d) => d.listNativeOrgMembers(membership.organizationId), {
      safeToRetry: true
    });
    const matching = active.filter((m) => m.userId === membership.userId);
    if (matching.length > 0) {
      for (const row of matching) {
        await callUserDirectory(env, (d) => d.setNativeMembershipRole(row.membershipId, role), {
          safeToRetry: false
        });
      }
      return;
    }
    const status = await callUserDirectory(env, (d) => d.orgMembershipStatus(membership.organizationId, membership.userId), {
      safeToRetry: true
    });
    if (status.memberDeleted || status.orgDeleted) return;
    const now = new Date().toISOString();
    await callUserDirectory(
      env,
      (d) =>
        d.upsertMembership({
          id: membership.membershipId,
          organization_id: membership.organizationId,
          user_id: membership.userId,
          role,
          status: membership.status,
          created_at: membership.createdAt,
          updated_at: now
        }),
      { safeToRetry: false }
    );
  };
  if (swallowErrors) {
    await run().catch((e: unknown) =>
      console.warn("auth/orgs: directory role mirror failed", e instanceof Error ? e.name : "error")
    );
  } else {
    await run();
  }
};

const mirrorWorkOsRemoval = async (apiKey: string, orgId: string, userId: string): Promise<void> => {
  try {
    const workosMemberships = (await listOrgs(apiKey, userId)).filter((m) => m.organizationId === orgId);
    for (const wm of workosMemberships) {
      try {
        await removeMembership(apiKey, wm.id);
      } catch (e) {
        if (!(e instanceof WorkOsAuthFailed && e.status === 404)) throw e;
      }
    }
  } catch (e) {
    console.warn(
      "auth/orgs: workos membership removal mirror failed",
      e instanceof WorkOsAuthFailed ? (e.status ?? "no status") : e instanceof Error ? e.name : "error"
    );
  }
};

const mirrorWorkOsRoleChange = async (
  apiKey: string,
  orgId: string,
  userId: string,
  role: string
): Promise<void> => {
  try {
    const workosMemberships = (await listOrgs(apiKey, userId)).filter((m) => m.organizationId === orgId);
    for (const wm of workosMemberships) {
      try {
        await setMembershipRole(apiKey, wm.id, role);
      } catch (e) {
        if (!(e instanceof WorkOsAuthFailed && e.status === 404)) throw e;
      }
    }
  } catch (e) {
    console.warn(
      "auth/orgs: workos membership role mirror failed",
      e instanceof WorkOsAuthFailed ? (e.status ?? "no status") : e instanceof Error ? e.name : "error"
    );
  }
};

const tombstoneMembership = async (
  env: Env,
  membership: {
    readonly membershipId: string;
    readonly organizationId: string;
    readonly userId: string;
    readonly role: string | null;
    readonly status: string;
    readonly createdAt: string;
  }
): Promise<void> => {
  const now = new Date().toISOString();
  if (env.USER_DIRECTORY) {
    if (isHybridWithWorkOs(env)) {
      await removeDirectoryMembershipsForUser(env, membership, now, true);
    } else {
      await callUserDirectory(
        env,
        (d) =>
          d.removeMembership(
            {
              id: membership.membershipId,
              organization_id: membership.organizationId,
              user_id: membership.userId,
              role: membership.role,
              status: membership.status,
              created_at: membership.createdAt,
              updated_at: now
            },
            now
          ),
        { safeToRetry: false }
      ).catch((e: unknown) => console.warn("auth/orgs: membership tombstone failed", String(e)));
    }
  }
  if (env.ORG_ROOMS) {
    await callOrgRoom(env, membership.organizationId, (r) => r.onMemberRevoked(membership.userId), {
      safeToRetry: false
    }).catch((e: unknown) => console.warn("auth/orgs: org room revocation failed", String(e)));
  }
};

const adminChange = async (
  ctx: OrgContext,
  demotes: boolean,
  change: (membership: MembershipRef) => Promise<void>
): Promise<Response> => {
  const locked = await lockOrgs(ctx.env, [ctx.orgId]);
  if (!locked) return busy();
  try {
    const refused = await gate(ctx, true);
    if (refused) return refused;
    const target = await otherMembership(ctx);
    if (target instanceof Response) return target;
    if (demotes) {
      let members: OrgMember[];
      try {
        members = await ctxListOrgMembers(ctx);
      } catch (e) {
        return upstream(e, "members");
      }
      const left = members.filter(
        (m) => m.role === "admin" && m.userId !== target.userId && m.membershipId !== ctx.itemId
      );
      if (left.length === 0) return json({ error: "last_admin" }, 409);
    }
    try {
      await change(target);
    } catch (e) {
      if (e instanceof WorkOsAuthFailed && e.code === "invalid_role") return json({ error: "invalid_role" }, 400);
      return upstream(e, "members");
    }
    return json({ ok: true });
  } finally {
    await locked.release();
  }
};

const removeMember: OrgHandler = (ctx) =>
  adminChange(ctx, true, async (membership) => {
    const now = new Date().toISOString();
    const hybrid = isHybridWithWorkOs(ctx.env);
    if (ctx.native) {
      if (hybrid) {
        await removeDirectoryMembershipsForUser(ctx.env, membership, now, false);
        if (ctx.env.ORG_ROOMS) {
          await callOrgRoom(ctx.env, membership.organizationId, (r) => r.onMemberRevoked(membership.userId), {
            safeToRetry: false
          }).catch((e: unknown) => console.warn("auth/orgs: org room revocation failed", String(e)));
        }
        if (!membership.userId.startsWith("cid_")) {
          await mirrorWorkOsRemoval(ctx.apiKey!, membership.organizationId, membership.userId);
        }
        return;
      }
      await callUserDirectory(ctx.env, (d) => d.removeNativeMembership(ctx.itemId!, now), {
        safeToRetry: false
      });
      if (ctx.env.ORG_ROOMS) {
        await callOrgRoom(ctx.env, membership.organizationId, (r) => r.onMemberRevoked(membership.userId), {
          safeToRetry: false
        }).catch((e: unknown) => console.warn("auth/orgs: org room revocation failed", String(e)));
      }
      return;
    }
    if (hybrid && membership.userId.startsWith("cid_")) {
      await removeDirectoryMembershipsForUser(ctx.env, membership, now, false);
      if (ctx.env.ORG_ROOMS) {
        await callOrgRoom(ctx.env, membership.organizationId, (r) => r.onMemberRevoked(membership.userId), {
          safeToRetry: false
        }).catch((e: unknown) => console.warn("auth/orgs: org room revocation failed", String(e)));
      }
      return;
    }
    let workosRemoved = false;
    try {
      await removeMembership(ctx.apiKey!, ctx.itemId!);
      workosRemoved = true;
    } catch (e) {
      if (hybrid && e instanceof WorkOsAuthFailed && e.status === 404) {
        const workosMemberships = (await listOrgs(ctx.apiKey!, membership.userId)).filter(
          (m) => m.organizationId === membership.organizationId
        );
        for (const wm of workosMemberships) {
          await removeMembership(ctx.apiKey!, wm.id);
          workosRemoved = true;
        }
      } else {
        throw e;
      }
    }
    if (hybrid && !workosRemoved) {
      await removeDirectoryMembershipsForUser(ctx.env, membership, now, false);
      if (ctx.env.ORG_ROOMS) {
        await callOrgRoom(ctx.env, membership.organizationId, (r) => r.onMemberRevoked(membership.userId), {
          safeToRetry: false
        }).catch((e: unknown) => console.warn("auth/orgs: org room revocation failed", String(e)));
      }
      return;
    }
    await tombstoneMembership(ctx.env, membership);
  });

const ROLES = new Set(["admin", "member"]);

const patchMember: OrgHandler = async (ctx) => {
  const role = (await bodyJson<{ role?: unknown }>(ctx.request))?.role;
  if (typeof role !== "string" || !ROLES.has(role)) return invalid();
  return adminChange(ctx, role !== "admin", async (membership) => {
    const hybrid = isHybridWithWorkOs(ctx.env);
    if (ctx.native) {
      if (hybrid) {
        await setDirectoryRoleForUser(ctx.env, membership, role, false);
        if (!membership.userId.startsWith("cid_")) {
          await mirrorWorkOsRoleChange(ctx.apiKey!, membership.organizationId, membership.userId, role);
        }
        return;
      }
      await callUserDirectory(ctx.env, (d) => d.setNativeMembershipRole(ctx.itemId!, role), { safeToRetry: false });
      return;
    }
    if (hybrid && membership.userId.startsWith("cid_")) {
      await setDirectoryRoleForUser(ctx.env, membership, role, false);
      return;
    }
    let workosUpdated = false;
    try {
      await setMembershipRole(ctx.apiKey!, ctx.itemId!, role);
      workosUpdated = true;
    } catch (e) {
      if (hybrid && e instanceof WorkOsAuthFailed && e.status === 404) {
        const workosMemberships = (await listOrgs(ctx.apiKey!, membership.userId)).filter(
          (m) => m.organizationId === membership.organizationId
        );
        for (const wm of workosMemberships) {
          await setMembershipRole(ctx.apiKey!, wm.id, role);
          workosUpdated = true;
        }
      } else {
        throw e;
      }
    }
    if (hybrid) {
      await setDirectoryRoleForUser(ctx.env, membership, role, workosUpdated);
    }
  });
};

const leaveOrg: OrgHandler = async (ctx) => {
  const locked = await lockOrgs(ctx.env, [ctx.orgId]);
  if (!locked) return busy();
  try {
    const refused = await gate(ctx, false);
    if (refused) return refused;
    let members: OrgMember[];
    try {
      members = await ctxListOrgMembers(ctx);
    } catch (e) {
      return upstream(e, "members");
    }
    const self = members.find((m) => m.userId === ctx.userId);
    if (!self) return forbidden();
    const others = members.filter((m) => m.userId !== ctx.userId);
    if (others.length === 0) return json({ error: "sole_member" }, 409);
    if (self.role === "admin" && !others.some((m) => m.role === "admin")) {
      return json({ error: "last_admin" }, 409);
    }
    if (ctx.native) {
      await callUserDirectory(ctx.env, (d) => d.removeNativeMembership(self.membershipId, new Date().toISOString()), {
        safeToRetry: false
      });
      if (ctx.env.ORG_ROOMS) {
        await callOrgRoom(ctx.env, ctx.orgId, (r) => r.onMemberRevoked(ctx.userId), { safeToRetry: false }).catch(
          (e: unknown) => console.warn("auth/orgs: org room revocation failed", String(e))
        );
      }
      return json({ ok: true });
    }
    try {
      await removeMembership(ctx.apiKey!, self.membershipId);
    } catch (e) {
      return upstream(e, "leave");
    }
    await tombstoneMembership(ctx.env, {
      membershipId: self.membershipId,
      organizationId: ctx.orgId,
      userId: ctx.userId,
      role: self.role,
      status: self.status,
      createdAt: self.createdAt
    });
    return json({ ok: true });
  } finally {
    await locked.release();
  }
};

const deleteOrgRoute: OrgHandler = async (ctx) => {
  const body = await bodyJson<{ confirm?: unknown; stepUp?: unknown }>(ctx.request);
  let membership: OrgMembership | undefined;
  try {
    membership = (await ctxListUserOrgs(ctx)).find((m) => m.organizationId === ctx.orgId);
  } catch (e) {
    return authFailed(e);
  }
  if (!membership || membership.role !== "admin") return forbidden();
  if (!ctx.native) {
    const hybridRefused = await hybridDirectoryRefusal(ctx.env, ctx.orgId, ctx.userId, true);
    if (hybridRefused) return hybridRefused;
  }

  let orgName = membership.name;
  try {
    const org = ctx.native
      ? await callUserDirectory(ctx.env, (d) => d.getNativeOrg(ctx.orgId), { safeToRetry: true })
      : await getOrganization(ctx.apiKey!, ctx.orgId);
    if (org?.name) orgName = org.name;
  } catch (e) {
    return upstream(e, "orgs");
  }
  const confirm = body?.confirm;
  if (typeof confirm !== "string" || confirm.trim() === "" || !confirms(confirm, orgName)) {
    return invalid();
  }
  if (!ctx.env.USER_DIRECTORY) return unavailable();
  const stepUp = await stepUpHash(body?.stepUp);
  if (!(await callUserDirectory(ctx.env, (d) => d.hasStepUp(ctx.userId, stepUp), { safeToRetry: true }))) {
    return stepUpRequired();
  }

  const locked = await lockOrgs(ctx.env, [ctx.orgId]);
  if (!locked) return busy();
  try {
    const refused = await gate(ctx, true);
    if (refused) return refused;
    let memberUserIds: string[] = [ctx.userId];
    if (isHybridWithWorkOs(ctx.env) && ctx.env.USER_DIRECTORY) {
      const [workosRes, nativeRes] = await Promise.allSettled([
        listWorkOsOrgMembersSafe(ctx.apiKey!, ctx.orgId),
        callUserDirectory(ctx.env, (d) => d.listNativeOrgMembers(ctx.orgId), { safeToRetry: true })
      ]);
      const ids = [ctx.userId];
      if (workosRes.status === "fulfilled") ids.push(...workosRes.value.map((m) => m.userId));
      if (nativeRes.status === "fulfilled") ids.push(...nativeRes.value.map((m) => m.userId));
      memberUserIds = [...new Set(ids)];
    } else {
      try {
        const members = await ctxListOrgMembers(ctx);
        memberUserIds = [...new Set([ctx.userId, ...members.map((m) => m.userId)])];
      } catch {
      }
    }
    if (!ctx.native) {
      try {
        await deleteOrg(ctx.apiKey!, ctx.orgId);
      } catch (e) {
        return upstream(e, "orgs");
      }
    } else if (isHybridWithWorkOs(ctx.env)) {
      await deleteOrg(ctx.apiKey!, ctx.orgId).catch((e: unknown) =>
        console.warn("auth/orgs/delete: workos org delete mirror failed", e instanceof Error ? e.name : "error")
      );
    }
    await callUserDirectory(ctx.env, (d) => d.useStepUp(ctx.userId, stepUp), { safeToRetry: false }).catch(() => undefined);
    const now = new Date().toISOString();
    await callUserDirectory(
      ctx.env,
      (d) =>
        d.removeOrganization(
          {
            id: ctx.orgId,
            name: orgName,
            external_id: null,
            domains: [],
            created_at: now,
            updated_at: now
          },
          now
        ),
      { safeToRetry: false }
    );
    if (ctx.env.ORG_ROOMS) {
      await callOrgRoom(ctx.env, ctx.orgId, (r) => r.purgeOrg(), { safeToRetry: false }).catch((e: unknown) =>
        console.warn("auth/orgs/delete: purging OrgRoom failed", String(e))
      );
    }
    if (ctx.env.ORG_PURGE) {
      await ctx.env.ORG_PURGE.create({
        id: `orgdel_${crypto.randomUUID().replace(/-/g, "")}`,
        params: {
          orgId: ctx.orgId,
          memberUserIds,
          requestedBy: ctx.userId
        }
      }).catch((e: unknown) => console.warn("auth/orgs/delete: starting ORG_PURGE failed", String(e)));
    }
    return json({ ok: true });
  } finally {
    await locked.release();
  }
};

const listUserInvitations = async (env: Env, apiKey: string, userId: string): Promise<Response> => {
  let user: WireProfile;
  try {
    user = await getUser(apiKey, userId);
  } catch (e) {
    return upstream(e, "invitations");
  }
  if (user.email_verified !== true) return json({ invitations: [] });
  let all: WireInvitation[];
  try {
    all = await listInvitationsByEmail(apiKey, user.email);
  } catch (e) {
    return upstream(e, "invitations");
  }
  const now = Date.now();
  const targetEmail = user.email.toLowerCase();
  const pending = all.filter((i) => {
    if (!i.organization_id || i.state !== "pending") return false;
    if (i.email.toLowerCase() !== targetEmail) return false;
    const expiresAt = Date.parse(i.expires_at);
    return Number.isFinite(expiresAt) && expiresAt > now;
  });
  const orgIds = [...new Set(pending.map((i) => i.organization_id!))];
  let knownNames: Record<string, string> = {};
  if (env.USER_DIRECTORY && orgIds.length > 0) {
    try {
      knownNames = await callUserDirectory(env, (d) => d.orgNames(orgIds), { safeToRetry: true });
    } catch {
    }
  }
  const missingNames = orgIds.filter((id) => !knownNames[id]);
  if (missingNames.length > 0) {
    const fetched = await Promise.allSettled(missingNames.map((id) => getOrganization(apiKey, id)));
    fetched.forEach((result, i) => {
      if (result.status === "fulfilled" && result.value?.name) {
        knownNames[missingNames[i]!] = result.value.name;
      }
    });
  }
  return json({
    invitations: pending.map((i) => ({
      id: i.id,
      organizationId: i.organization_id!,
      organizationName: knownNames[i.organization_id!] ?? i.organization_id!,
      email: i.email,
      role: i.role_slug ?? "member",
      state: i.state,
      expiresAt: i.expires_at,
      createdAt: i.created_at
    }))
  });
};

const verifyCallableInvitation = async (
  apiKey: string,
  userId: string,
  invitationId: string
): Promise<{ invitation: WireInvitation & { organization_id: string }; user: WireProfile } | Response> => {
  let invitation: WireInvitation | undefined;
  let user: WireProfile;
  try {
    [invitation, user] = await Promise.all([getInvitation(apiKey, invitationId), getUser(apiKey, userId)]);
  } catch (e) {
    return upstream(e, "invitations");
  }
  if (!invitation || !invitation.organization_id) return notFound();
  if (user.email_verified !== true || invitation.email.toLowerCase() !== user.email.toLowerCase()) {
    return forbidden();
  }
  if (invitation.state !== "pending") return json({ error: "not_pending" }, 409);
  const expiresAt = Date.parse(invitation.expires_at);
  if (!Number.isFinite(expiresAt) || expiresAt <= Date.now()) {
    return json({ error: "expired" }, 409);
  }
  return { invitation: invitation as WireInvitation & { organization_id: string }, user };
};

const acceptUserInvitation = async (
  env: Env,
  apiKey: string,
  userId: string,
  invitationId: string
): Promise<Response> => {
  const verified = await verifyCallableInvitation(apiKey, userId, invitationId);
  if (verified instanceof Response) return verified;
  const { invitation, user } = verified;
  const orgId = invitation.organization_id;
  const role = invitation.role_slug === "admin" ? "admin" : "member";
  const locked = await lockOrgs(env, [orgId]);
  if (!locked) return busy();
  try {
    let membership: Awaited<ReturnType<typeof ensureMembership>>;
    try {
      membership = await ensureMembership(apiKey, orgId, userId, role);
    } catch (e) {
      return upstream(e, "invitations");
    }
    await revokeInvitation(apiKey, invitation.id).catch((e: unknown) => {
      if (!(e instanceof WorkOsAuthFailed && (e.status === 404 || e.status === 409))) {
        console.warn("auth/invitations/accept: revoke invitation failed", String(e));
      }
    });
    if (env.USER_DIRECTORY) {
      await callUserDirectory(
        env,
        async (d) => {
          await d.upsert(user);
          await d.upsertMembership(membership);
        },
        { safeToRetry: false }
      ).catch((e: unknown) => console.warn("auth/invitations/accept: directory update failed", String(e)));
    }
    if (env.ORG_ROOMS) {
      await callOrgRoom(env, orgId, (r) => r.clearRevocation(userId), { safeToRetry: false }).catch((e: unknown) =>
        console.warn("auth/invitations/accept: clearing revocation failed", String(e))
      );
    }
    return json({ ok: true, organizationId: orgId, role });
  } finally {
    await locked.release();
  }
};

const declineUserInvitation = async (apiKey: string, userId: string, invitationId: string): Promise<Response> => {
  const verified = await verifyCallableInvitation(apiKey, userId, invitationId);
  if (verified instanceof Response) return verified;
  try {
    await revokeInvitation(apiKey, verified.invitation.id);
  } catch (e) {
    return upstream(e, "invitations");
  }
  return json({ ok: true });
};

const listOrgInvitations: OrgHandler = async (ctx) => {
  const refused = await gate(ctx, true);
  if (refused) return refused;
  if (ctx.native) return json({ invitations: [] });
  let all: WireInvitation[];
  try {
    all = await listInvitations(ctx.apiKey!, ctx.orgId);
  } catch (e) {
    return upstream(e, "invitations");
  }
  const now = Date.now();
  const cutoff = now - EXPIRED_INVITATION_DAYS * 86_400_000;
  const invitations = all.flatMap((i) => {
    if (i.organization_id !== ctx.orgId) return [];
    const expiresAt = Date.parse(i.expires_at);
    const state = i.state === "pending" && expiresAt <= now ? "expired" : i.state;
    if (state !== "pending" && !(state === "expired" && expiresAt >= cutoff)) return [];
    return [{ id: i.id, email: i.email, state: state as "pending" | "expired", expiresAt: i.expires_at, createdAt: i.created_at }];
  });
  return json({ invitations });
};

const orgInvitation = async (ctx: OrgContext): Promise<WireInvitation | Response> => {
  if (ctx.native) return notFound();
  try {
    const invitation = await getInvitation(ctx.apiKey!, ctx.itemId!);
    return invitation && invitation.organization_id === ctx.orgId ? invitation : notFound();
  } catch (e) {
    return upstream(e, "invitations");
  }
};

const revokeOrgInvitation: OrgHandler = async (ctx) => {
  const refused = await gate(ctx, true);
  if (refused) return refused;
  if (ctx.native) return notFound();
  const invitation = await orgInvitation(ctx);
  if (invitation instanceof Response) return invitation;
  if (invitation.state === "pending" || invitation.state === "expired") {
    try {
      await revokeInvitation(ctx.apiKey!, invitation.id);
    } catch (e) {
      return upstream(e, "invitations");
    }
  }
  return json({ ok: true });
};

const resendOrgInvitation: OrgHandler = async (ctx) => {
  const refused = await gate(ctx, true);
  if (refused) return refused;
  if (ctx.native) return notFound();
  const invitation = await orgInvitation(ctx);
  if (invitation instanceof Response) return invitation;
  if (invitation.state !== "pending" && invitation.state !== "expired") return json({ error: "not_pending" }, 409);
  if (
    ctx.env.USER_DIRECTORY &&
    !(await callUserDirectory(ctx.env, (d) => d.takeInviteQuota(ctx.userId, 1), { safeToRetry: false }))
  ) {
    return json({ error: "rate_limited" }, 429);
  }
  try {
    if ((await resendInvitation(ctx.apiKey!, invitation.id)) === "sent") return json({ ok: true });
    if (invitation.state === "pending") await revokeInvitation(ctx.apiKey!, invitation.id);
  } catch (e) {
    return upstream(e, "invitations");
  }
  const outcome = await sendInvitation(ctx.apiKey!, {
    email: invitation.email,
    organizationId: ctx.orgId,
    inviterUserId: ctx.userId
  });
  if (outcome === "sent") return json({ ok: true });
  if (outcome === "exists") return json({ error: "exists" }, 409);
  return json({ error: "upstream" }, 502);
};

export const MAX_INVITES_PER_REQUEST = 10;

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

const inviteEmails = (body: unknown): string[] | undefined => {
  const emails = (body as { emails?: unknown } | undefined)?.emails;
  if (!Array.isArray(emails) || emails.length > 100 || !emails.every((e) => typeof e === "string")) return undefined;
  const seen = new Map<string, string>();
  for (const raw of emails as string[]) {
    const email = raw.trim();
    if (email && !seen.has(email.toLowerCase())) seen.set(email.toLowerCase(), email);
  }
  return seen.size >= 1 && seen.size <= MAX_INVITES_PER_REQUEST ? [...seen.values()] : undefined;
};

const invite = async (
  request: Request,
  env: Env,
  apiKey: string,
  userId: string,
  organizationId: string
): Promise<Response> => {
  const emails = inviteEmails(await bodyJson<unknown>(request));
  if (!emails) return json({ error: "invalid" }, 400);
  try {
    const memberships = await listOrgs(apiKey, userId);
    if (!memberships.some((m) => m.organizationId === organizationId && m.role === "admin")) {
      return json({ error: "forbidden" }, 403);
    }
  } catch (e) {
    return authFailed(e);
  }
  const hybridRefused = await hybridDirectoryRefusal(env, organizationId, userId, true);
  if (hybridRefused) return hybridRefused;
  if (
    env.USER_DIRECTORY &&
    !(await callUserDirectory(env, (d) => d.takeInviteQuota(userId, emails.length), { safeToRetry: false }))
  ) {
    return json({ error: "rate_limited" }, 429);
  }
  const outcomes = await Promise.all(
    emails.map((email) =>
      EMAIL_RE.test(email) && email.length <= 254
        ? sendInvitation(apiKey, { email, organizationId, inviterUserId: userId })
        : ("invalid" as const)
    )
  );
  return json({
    sent: emails.filter((_, i) => outcomes[i] === "sent"),
    failed: emails.flatMap((email, i) => (outcomes[i] === "sent" ? [] : [{ email, error: outcomes[i] }]))
  });
};

export const escapeHtml = (s: string): string =>
  s
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");

const cliPage = (body: string): string => `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<meta name="robots" content="noindex" />
<title>Cielon — sign in</title>
<style>
  body { margin: 0; min-height: 100vh; display: grid; place-items: center;
         background: #0a0a0a; color: #ededed;
         font: 15px/1.6 ui-sans-serif, system-ui, sans-serif; }
  main { max-width: 34rem; padding: 2rem; text-align: center; }
  h1 { font-size: 1.05rem; font-weight: 600; margin: 0 0 0.75rem; }
  p { color: #a1a1a1; margin: 0.25rem 0; }
  code#paste { display: block; margin: 1.25rem 0 0.75rem; padding: 0.9rem 1rem;
         background: #171717; border: 1px solid #2e2e2e; border-radius: 8px;
         font: 13px/1.5 ui-monospace, monospace; word-break: break-all;
         user-select: all; cursor: pointer; }
  button { margin-top: 0.25rem; padding: 0.45rem 1rem; border-radius: 8px;
         border: 1px solid #2e2e2e; background: #ededed; color: #0a0a0a;
         font: 500 13px ui-sans-serif, system-ui, sans-serif; cursor: pointer; }
</style>
</head>
<body><main>${body}</main></body>
</html>`;

const html = (body: string, status = 200): Response =>
  new Response(body, { status, headers: { "content-type": "text/html; charset=utf-8" } });

const cliCallback = (url: URL): Response => {
  const code = url.searchParams.get("code");
  const state = url.searchParams.get("state");
  const denied = url.searchParams.get("error");
  if (denied || !code || !state) {
    const detail = denied
      ? `Sign-in was not completed (${escapeHtml(denied)}).`
      : "This link is missing its sign-in code.";
    return html(
      cliPage(`<h1>Sign-in failed</h1><p>${detail}</p><p>Start again from your terminal.</p>`),
      400
    );
  }
  const paste = `${escapeHtml(state)}.${escapeHtml(code)}`;
  return html(
    cliPage(
      `<h1>Almost there</h1>
<p>Paste this code into the terminal that asked for it:</p>
<code id="paste">${paste}</code>
<button onclick="navigator.clipboard.writeText(document.getElementById('paste').textContent).then(()=>{this.textContent='Copied'})">Copy code</button>
<p style="margin-top:1rem;font-size:13px">This code expires in a few minutes and only works on the device that started sign-in.</p>`
    )
  );
};
